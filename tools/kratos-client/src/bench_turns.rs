use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use fake_agents::codex_control::{self, ControlRequest};
use kratos_api_client::{Client, ClientError, EventSocket, Incoming};
use kratos_protocol::{
    CreateThread, Provider, RequiredText, Seq, ServerMessage, Thread, ThreadEventBody, TurnOutcome,
    routes,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::bench::temp_workspace;
use crate::{BenchError, BenchReport};

const WAIT: Duration = Duration::from_secs(10);
const THREADS: usize = 8;
const TURNS: usize = 200;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnBenchReport {
    pub threads: usize,
    pub warmup_turns: usize,
    pub dispatch: BenchReport,
    pub completion: BenchReport,
    pub measurement: &'static str,
}

pub fn bench_turns(client: &Client, control_file: &Path) -> Result<TurnBenchReport, BenchError> {
    client.get(routes::USAGE)?.parse::<Value>()?;
    let threads = create_threads(client)?;
    let mut socket = subscribe_all(client, &threads)?;
    let mut fakes = warm_sessions(client, control_file, &threads, &mut socket)?;
    let (dispatch, completion) = measure_turns(client, &threads, &mut fakes, &mut socket)?;
    Ok(TurnBenchReport {
        threads: THREADS,
        warmup_turns: THREADS,
        dispatch: BenchReport::from_latencies(dispatch),
        completion: BenchReport::from_latencies(completion),
        measurement: "Upper bounds: client POST to fake turn/start receipt; completion injection to client event. Includes localhost transport; excludes model time and eight warmup turns.",
    })
}

fn subscribe_all(client: &Client, threads: &[Thread]) -> Result<EventSocket, BenchError> {
    let mut socket = client.connect_events(&[])?;
    for thread in threads {
        socket.subscribe(&thread.id, Seq::BEFORE_FIRST)?;
    }
    Ok(socket)
}

fn measure_turns(
    client: &Client,
    threads: &[Thread],
    fakes: &mut [(Control, Observer)],
    socket: &mut EventSocket,
) -> Result<(Vec<Duration>, Vec<Duration>), BenchError> {
    let mut dispatch = Vec::with_capacity(TURNS);
    let mut completion = Vec::with_capacity(TURNS);
    for number in THREADS..THREADS + TURNS {
        let thread = &threads[number % THREADS];
        let (control, observer) = &mut fakes[number % THREADS];
        let (sent, completed) = measure_turn(client, thread, number, observer, control, socket)?;
        dispatch.push(sent);
        completion.push(completed);
    }
    Ok((dispatch, completion))
}

fn warm_sessions(
    client: &Client,
    control_file: &Path,
    threads: &[Thread],
    socket: &mut EventSocket,
) -> Result<Vec<(Control, Observer)>, BenchError> {
    let mut fakes = Vec::with_capacity(threads.len());
    for (number, thread) in threads.iter().enumerate() {
        fakes.push(warm_up(client, control_file, thread, number, socket)?);
    }
    for (control, _) in &mut fakes {
        control
            .call(ControlRequest {
                method: "test/echo",
                params: json!({}),
            })
            .map_err(|error| {
                BenchError::Failed(format!(
                    "a warmed Codex process exited before measurement: {error}"
                ))
            })?;
    }
    Ok(fakes)
}

fn create_threads(client: &Client) -> Result<Vec<Thread>, BenchError> {
    let workspace = client.create_workspace(&temp_workspace("turn benchmark"))?;
    (0..THREADS)
        .map(|number| {
            client.create_thread(&CreateThread {
                workspace_id: workspace.id.clone(),
                title: RequiredText::new(&format!("bench {number}"))
                    .expect("the title is not blank"),
                provider: Provider::Codex,
                settings: None,
                place: None,
            })
        })
        .collect::<Result<_, _>>()
        .map_err(BenchError::from)
}

fn warm_up(
    client: &Client,
    control_file: &Path,
    thread: &Thread,
    number: usize,
    socket: &mut EventSocket,
) -> Result<(Control, Observer), BenchError> {
    let known = codex_control::every_port(control_file);
    let message_id = format!("bench-{number}");
    client
        .post(
            &routes::thread_messages(&thread.id),
            &json!({ "messageId": message_id, "text": message_id }),
        )?
        .parse::<Value>()?;
    let (mut fake, request) = started_fake(control_file, &known, &message_id)?;
    let native_id = started_thread(&request, &message_id)?.to_owned();
    let turn_id = format!("bench-turn-{number}");
    fake.call(codex_control::settle_start(
        &turn_id,
        "inProgress",
        Some(&native_id),
    ))?;
    fake.call(codex_control::complete(&native_id, &turn_id, "completed"))?;
    await_completion(socket, &thread.id, &turn_id)?;
    let observer = Observer::start(&mut fake)?;
    Ok((fake, observer))
}

fn started_fake(
    control_file: &Path,
    known: &[u16],
    message_id: &str,
) -> Result<(Control, Value), BenchError> {
    let deadline = Instant::now() + WAIT;
    loop {
        let started = codex_control::every_port(control_file)
            .into_iter()
            .filter(|port| !known.contains(port))
            .find_map(|port| {
                let mut fake = Control::at(port).ok()?;
                let held = fake.call(ControlRequest {
                    method: "test/turnRequests",
                    params: json!({}),
                });
                let request = held
                    .ok()?
                    .as_array()?
                    .iter()
                    .find(|request| started_thread(request, message_id).is_ok())?
                    .clone();
                Some((fake, request))
            });
        if let Some(started) = started {
            return Ok(started);
        }
        if Instant::now() >= deadline {
            return Err(ClientError::TimedOut(WAIT).into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn measure_turn(
    client: &Client,
    thread: &Thread,
    number: usize,
    observer: &Observer,
    fake: &mut Control,
    socket: &mut EventSocket,
) -> Result<(Duration, Duration), BenchError> {
    let message_id = format!("bench-{number}");
    let posted_at = Instant::now();
    client
        .post(
            &routes::thread_messages(&thread.id),
            &json!({ "messageId": message_id, "text": message_id }),
        )?
        .parse::<Value>()?;
    let (request, received_at) = observer
        .arrivals
        .recv_timeout(WAIT)
        .map_err(|_| BenchError::from(ClientError::TimedOut(WAIT)))??;
    let native_id = started_thread(&request, &message_id)?;
    let turn_id = format!("bench-turn-{number}");
    let settled = codex_control::settle_start(&turn_id, "inProgress", Some(native_id));
    fake.call(settled)?;
    let completion_sent = Instant::now();
    let completed = codex_control::complete(native_id, &turn_id, "completed");
    fake.call(completed)?;
    await_completion(socket, &thread.id, &turn_id)?;
    Ok((
        received_at.duration_since(posted_at),
        completion_sent.elapsed(),
    ))
}

fn started_thread<'a>(request: &'a Value, message_id: &str) -> Result<&'a str, BenchError> {
    let expected =
        request["method"] == "turn/start" && request["params"]["input"][0]["text"] == message_id;
    match request["params"]["threadId"].as_str() {
        Some(native_id) if expected => Ok(native_id),
        _ => Err(BenchError::Failed(format!(
            "unexpected turn request: {request}"
        ))),
    }
}

fn check_completion_message(
    text: &str,
    thread_id: &kratos_protocol::ThreadId,
    turn_id: &str,
) -> Result<bool, BenchError> {
    let message: ServerMessage =
        serde_json::from_str(text).map_err(|source| ClientError::Json {
            what: "benchmark event",
            source,
        })?;
    match message {
        ServerMessage::Event { event } => {
            if let ThreadEventBody::TurnCompleted {
                turn_id: completed_id,
                outcome,
                ..
            } = event.event
            {
                if (&event.thread_id, completed_id.as_str()) != (thread_id, turn_id)
                    || outcome != TurnOutcome::Completed
                {
                    return Err(BenchError::Failed(format!(
                        "unexpected completion: {completed_id}, {outcome:?}"
                    )));
                }
                return Ok(true);
            }
            Ok(false)
        }
        ServerMessage::Error { message, .. } => Err(ClientError::Engine(message).into()),
        _ => Ok(false),
    }
}

fn await_completion(
    socket: &mut EventSocket,
    thread_id: &kratos_protocol::ThreadId,
    turn_id: &str,
) -> Result<(), BenchError> {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let text = match socket.next_incoming(remaining)? {
            Some(Incoming::Text(text)) => text,
            Some(Incoming::Closed(code)) => {
                let code = code.map_or("no close code".to_owned(), |code| format!("code {code}"));
                return Err(BenchError::Failed(format!(
                    "the engine closed the event socket ({code}) before turn {turn_id} completed"
                )));
            }
            None => return Err(ClientError::TimedOut(WAIT).into()),
        };
        if check_completion_message(&text, thread_id, turn_id)? {
            return Ok(());
        }
    }
    Err(ClientError::TimedOut(WAIT).into())
}

struct Control(BufReader<TcpStream>);

impl Control {
    fn at(port: u16) -> Result<Self, BenchError> {
        let stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(WAIT))?;
        stream.set_write_timeout(Some(WAIT))?;
        Ok(Self(BufReader::new(stream)))
    }

    fn call(
        &mut self,
        ControlRequest { method, params }: ControlRequest,
    ) -> Result<Value, BenchError> {
        writeln!(
            self.0.get_mut(),
            "{}",
            json!({ "id": 1, "method": method, "params": params })
        )?;
        let mut line = String::new();
        self.0.read_line(&mut line)?;
        let response: Value = serde_json::from_str(&line).map_err(|source| ClientError::Json {
            what: "fake-codex control response",
            source,
        })?;
        if response.get("error").is_some() || response.get("result").is_none() {
            return Err(BenchError::Failed(format!("{method} failed: {response}")));
        }
        Ok(response["result"].clone())
    }
}

type Arrival = Result<(Value, Instant), BenchError>;

struct Observer {
    stream: TcpStream,
    arrivals: mpsc::Receiver<Arrival>,
}

impl Observer {
    fn start(fake: &mut Control) -> Result<Self, BenchError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        fake.call(ControlRequest {
            method: "test/observeTurns",
            params: json!({ "port": listener.local_addr()?.port() }),
        })?;
        let (stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(WAIT))?;
        let reader = BufReader::new(stream.try_clone()?);
        let (send, arrivals) = mpsc::channel();
        thread::spawn(move || read_arrivals(reader, send));
        Ok(Self { stream, arrivals })
    }
}

fn read_arrivals(reader: BufReader<TcpStream>, send: mpsc::Sender<Arrival>) {
    for line in reader.lines() {
        let received_at = Instant::now();
        let arrival = line.map_err(BenchError::from).and_then(|line| {
            serde_json::from_str(&line)
                .map(|request| (request, received_at))
                .map_err(|source| {
                    BenchError::from(ClientError::Json {
                        what: "observed turn request",
                        source,
                    })
                })
        });
        if send.send(arrival).is_err() {
            break;
        }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::ThreadId;

    use super::*;

    #[test]
    fn the_benchmark_waits_for_a_thread_s_fake_codex_that_starts_late() {
        let dir = tempfile::tempdir().unwrap();
        let control_file = dir.path().join("fake-codex-control");
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let late_file = dir.path().join("fake-codex-control.4242");
        let starter = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            codex_control::write_port(&late_file, port).unwrap();
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let held = json!({ "id": 1, "result": [{ "method": "turn/start",
                "params": { "threadId": "t1", "input": [{ "text": "bench-0" }] } }] });
            writeln!(reader.get_mut(), "{held}").unwrap();
        });

        let started = started_fake(&control_file, &[], "bench-0");

        starter.join().unwrap();
        let (_, request) = started.expect("the late fake is found");
        assert_eq!(request["params"]["threadId"], "t1");
    }

    #[test]
    fn a_missing_control_port_reports_its_file_when_the_deadline_expires() {
        let dir = tempfile::tempdir().unwrap();
        let control_file = dir.path().join("missing-control");

        let error = codex_control::wait_for_port(&control_file, Duration::ZERO).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("missing-control"), "{error}");
    }

    #[test]
    fn a_closed_event_socket_is_reported_as_closed_not_as_a_timeout() {
        use tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

        for (frame, diagnostic) in [
            (None, "(no close code)"),
            (
                Some(CloseFrame {
                    code: CloseCode::Normal,
                    reason: "".into(),
                }),
                "(code 1000)",
            ),
        ] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let mut socket = tungstenite::accept(stream).unwrap();
                socket.close(frame).unwrap();
                while socket.read().is_ok() {}
            });
            let mut socket = Client::new(&format!("http://{address}"))
                .unwrap()
                .connect_events(&[])
                .unwrap();

            let error = await_completion(&mut socket, &ThreadId::new("thread".to_owned()), "turn")
                .unwrap_err()
                .to_string();

            drop(socket);
            server.join().unwrap();
            assert!(error.contains("closed"), "{error}");
            assert!(!error.contains("nothing arrived"), "{error}");
            assert!(error.contains(diagnostic), "{error}");
        }
    }
}
