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

const WORST_TURN: &[Step] = &[
    Step::Think { ticks: 20 },
    Step::Call {
        tool: agent::Tool::Search,
        target: "sidebar overflow min_w_0 truncate northwind-industries-holdings-customer-portal",
        ticks: 5,
        output: "crates/northwind-industries-holdings-customer-portal-monorepo/apps/web/src/components/navigation/sidebar/SidebarThreadRow.tsx:1284  <div className=\"min-w-0 truncate\">",
    },
    Step::Call {
        tool: agent::Tool::Read,
        target: "crates/northwind-industries-holdings-customer-portal-monorepo/apps/web/src/components/navigation/sidebar/SidebarThreadRow.tsx",
        ticks: 5,
        output: "",
    },
    Step::Call {
        tool: agent::Tool::Run,
        target: "cargo test --workspace --locked --no-fail-fast -- --test-threads=1 sidebar::tests::a_team_tile_opens_its_crew_and_a_waiting_thread_shows_its_question",
        ticks: 5,
        output: "error[E0308]: mismatched types\n  --> crates/kratos-app/src/sample_data.rs:63:42\n   |\n63 |             let mut thread = Thread::new(id as u64, title.into(), Provider::ALL[id % 4].default_model());\n   |                              ----------- ^^^^^^^^^ expected `u32`, found `u64`\nerror: could not compile `kratos-app` (bin \"kratos-app\") due to 1 previous error; 1 warning emitted",
    },
    Step::Say(
        "Bartholomew's report links to https://northwind-industries-holdings.example.com/customer-portal/issues/128475?utm_source=slack&utm_medium=share&utm_campaign=q4-launch-retro-followup-aleksandra which has no break points.\n\n```rust\nlet very_long_line_that_never_wraps_in_the_code_block = northwind::customer_portal::navigation::sidebar::thread_row::render(&props, &on_action, window, cx);\n```\n\n| Field | Worst case |\n| --- | --- |\n| name | Aleksandra Wiśniewska-Kowalczyk |\n| email | bartholomew.fitzgerald@northwind-industries-holdings.example.com |\n\nسلام — این متن راست‌به‌چپ است. 修复侧边栏在窄窗口下的溢出问题。",
    ),
];

pub(crate) fn uses_engine() -> bool {
    chosen() == Set::Demo
}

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
                Provider::ALL[id % Provider::ALL.len()].default_model(),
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
    threads[3].entries[0] = threads::Entry::You {
        text: "https://northwind-industries-holdings.example.com/customer-portal/issues/128475?utm_source=slack&utm_medium=share&utm_campaign=q4-launch-retro-followup-aleksandra\n\nCan you look at why the sidebar overflows? Aleksandra Wiśniewska-Kowalczyk reported it from a 1366×768 laptop.".into(),
        files: Vec::new(),
    };
    threads[3].entries[1] = threads::Entry::Agent(agent::Turn::finished(WORST_TURN));
    for (at, steps) in [(0, ASKS_LONG), (2, ASKS_LINES)] {
        let mut turn = threads[at].turn(steps);
        while turn.advance() {}
        threads[at].entries[1] = threads::Entry::Agent(turn);
    }
    for at in [4, 5] {
        threads[at].entries[1] = threads::Entry::Agent(threads[at].turn(WORKS));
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
        reviewer: Provider::GrokBuild.default_model(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worst_case_set_keeps_two_threads_working_and_two_waiting() {
        let threads = worst_threads();
        let working = threads.iter().filter(|thread| thread.is_working()).count();
        let waiting = threads
            .iter()
            .filter(|thread| thread.question().is_some())
            .count();
        assert_eq!((working, waiting), (2, 2));
    }
}
