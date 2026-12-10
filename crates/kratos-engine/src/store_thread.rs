use kratos_store::Store;
use tokio::sync::{mpsc, oneshot};

const QUEUED_JOBS: usize = 64;

type Job = Box<dyn FnOnce(&mut Store) + Send>;

pub fn channel() -> (StoreThread, StoreJobs) {
    let (jobs, queue) = mpsc::channel(QUEUED_JOBS);
    (StoreThread { jobs }, StoreJobs { queue })
}

#[derive(Clone)]
pub struct StoreThread {
    jobs: mpsc::Sender<Job>,
}

impl StoreThread {
    pub async fn call<T, F>(&self, job: F) -> T
    where
        F: FnOnce(&mut Store) -> T + Send + 'static,
        T: Send + 'static,
    {
        let (reply, result) = oneshot::channel();
        let job: Job = Box::new(move |store| {
            let _ = reply.send(job(store));
        });
        self.jobs
            .send(job)
            .await
            .expect("the store thread outlives its handles");
        result
            .await
            .expect("the store thread finishes every job it takes")
    }
}

pub struct StoreJobs {
    queue: mpsc::Receiver<Job>,
}

impl StoreJobs {
    pub fn run(mut self, mut store: Store) {
        while let Some(job) = self.queue.blocking_recv() {
            job(&mut store);
        }
    }
}
