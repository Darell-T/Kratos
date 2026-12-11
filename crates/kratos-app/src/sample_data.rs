use std::{env, path::PathBuf};

use crate::{
    agent::{self, Step},
    provider::Provider,
    team::Team,
    threads::{self, Thread},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Set {
    Demo,
    Worst,
    Empty,
    One,
}

fn chosen() -> Set {
    if !cfg!(debug_assertions) {
        return Set::Demo;
    }
    match env::var("KRATOS_SAMPLE_DATA").as_deref() {
        Ok("worst") => Set::Worst,
        Ok("empty") => Set::Empty,
        Ok("one") => Set::One,
        _ => Set::Demo,
    }
}

const ASKS_LONG: &[Step] = &[Step::Ask {
    command: "git push --force-with-lease origin aleksandra-wisniewska-kowalczyk/fix-sidebar-overflow-on-narrow-windows",
    reason: "Push the branch.",
}];

const ASKS_LINES: &[Step] = &[Step::Ask {
    command: "cat <<'EOF' > .env.local\nDATABASE_URL=postgres://localhost:5432/northwind\nEOF",
    reason: "Write the local settings.",
}];

const WORKS: &[Step] = &[Step::Think { ticks: 1_000_000 }];

pub(crate) fn threads() -> Vec<Thread> {
    match chosen() {
        Set::Demo => threads::samples(),
        Set::Empty => Vec::new(),
        Set::One => threads::samples().into_iter().take(1).collect(),
        Set::Worst => worst_threads(),
    }
}

fn worst_threads() -> Vec<Thread> {
    let titles = [
        "Fix the flaky windows-latest CI job that times out in cargo test --workspace on the third retry",
        "Jo",
        "修复侧边栏在窄窗口下的溢出问题",
        "🚀 Ship the Wiśniewska-Kowalczyk importer",
        "crates/kratos-app/src/shell/navigation.rs::handle_sidebar_action",
        "Review bartholomew.fitzgerald@northwind-industries-holdings.example.com's PR",
    ];
    let mut threads: Vec<Thread> = (0..40)
        .map(|id| {
            let title = titles[id % titles.len()];
            let mut thread = Thread::new(
                id as u32,
                title.into(),
                Provider::ALL[id % 4].default_model(),
            );
            thread.entries.push(threads::Entry::You {
                text: "Go.".into(),
                files: Vec::new(),
            });
            thread
                .entries
                .push(threads::Entry::Agent(agent::Turn::finished(agent::SHORT)));
            thread
        })
        .collect();
    for (at, steps) in [(0, ASKS_LONG), (2, ASKS_LINES), (4, WORKS), (5, WORKS)] {
        let mut turn = threads[at].turn(steps);
        while turn.advance() {}
        threads[at].entries[1] = threads::Entry::Agent(turn);
    }
    threads[1].pinned = true;
    threads
}

pub(crate) fn teams() -> Vec<Team> {
    if chosen() != Set::Worst {
        return Vec::new();
    }
    let team = |name: &str, picture: Option<&str>, orchestrator: bool| Team {
        name: name.into(),
        picture: picture.map(PathBuf::from),
        orchestrator: orchestrator.then(|| Provider::Claude.models()[1]),
        builder: Provider::OpenAi.models()[1],
        reviewer: Provider::Cursor.default_model(),
    };
    vec![
        team("Night shift", None, true),
        team("Aleksandra Wiśniewska-Kowalczyk's reviewers", None, false),
        team("Jo", Some("C:/Users/Public/deleted-team-photo.png"), false),
        team("łódź crew", None, true),
        team("👩‍💻 Pair", None, false),
        team("   ", None, false),
        team("Q4 launch", None, false),
        team("Infra", None, true),
        team("Docs", None, false),
    ]
}
