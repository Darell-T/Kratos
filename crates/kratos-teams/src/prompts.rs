use crate::evidence::{EVIDENCE_TIMEOUT, MIN_QUOTE_LEN, tail_chars};
use crate::facts::ProbePolicy;
use crate::members::Role;
use crate::reports::{FindingId, Kind, ResponseOutcome, Verdict};
use crate::security_triggers::TriggerHit;
use crate::task_plan::ScopePattern;
use crate::view::{
    Answerer, Brief, Direction, Finding, FindingStatus, Note, Pass, PlanState, Probe, ProbeStatus,
    Question, Resolution, ReviewJob, Run, TaskView, Work,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Fresh,
    Continuing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Unix,
}

pub struct PromptContext<'a> {
    pub session: Session,
    pub diff_stat: &'a str,
    pub platform: Platform,
}

pub fn message(view: &TaskView, run: &Run, ctx: &PromptContext<'_>) -> String {
    if let (Some(note), Session::Continuing) = (&run.note, ctx.session) {
        return sections([Some(correction(note)), carried_text(&run.carried)]);
    }
    let body = match &run.work {
        Work::Plan { author, feedback } => plan_message(view, *author, feedback.as_deref()),
        Work::Implement { brief } => implement_message(view, brief, ctx),
        Work::Answer { question } => answer_message(view, question),
        Work::Rule { disputed, .. } => ruling_message(view, disputed),
        Work::Review { job } => review_message(view, job, ctx),
    };
    let note = run
        .note
        .as_ref()
        .filter(|_| Note::reaches_new_session(run.role))
        .map(correction);
    sections([
        note,
        Some(body),
        resolutions_text(&run.resolutions),
        carried_text(&run.carried),
    ])
}

fn sections<I: IntoIterator<Item = Option<String>>>(parts: I) -> String {
    parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn bullets<I: IntoIterator<Item = D>, D: std::fmt::Display>(items: I) -> String {
    items
        .into_iter()
        .map(|item| format!("- {item}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn csv<I: IntoIterator<Item = D>, D: std::fmt::Display>(items: I) -> String {
    items
        .into_iter()
        .map(|item| format!("{item}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub const STEP_BACK_TEXT: &str = "The work has not converged, so the approach may be wrong. Before you change more code, step back. Reread the task and the findings, write down what your earlier fixes had in common and why they did not hold, then choose a different approach.";

fn correction(note: &Note) -> String {
    match note {
        Note::InvalidReport { error } => format!(
            "Kratos could not accept your last report:\n\n{error}\n\nEnd your turn with a corrected report."
        ),
        Note::UncheckedEdits => "You changed files after the last command you ran. Run your checks after your last edit, then end your turn with your report.".to_owned(),
        Note::Lost { reason } => format!(
            "Your previous turn did not finish ({reason}). This folder may hold its partial work. Inspect it with git status and git diff, finish the work, then end your turn with your report."
        ),
        Note::VerdictMismatch { verdict, findings } => verdict_correction(*verdict, findings),
    }
}

fn verdict_correction(verdict: Verdict, findings: &[Finding]) -> String {
    let shown = bullets(
        findings
            .iter()
            .filter(|f| verdict == Verdict::ChangesRequested || f.is_open())
            .map(|f| format!("{}: {}", finding_line(f), outcome(&f.status))),
    );
    match verdict {
        Verdict::Approve => format!(
            "Your verdict is approve, but Kratos confirmed findings that block:\n\n{shown}\n\nEnd your turn with a corrected report: use changes_requested, or change a finding that should not block."
        ),
        Verdict::ChangesRequested => format!(
            "Your verdict is changes_requested, but no finding blocks. This is what Kratos made of each one:\n\n{shown}\n\nEnd your turn with a corrected report: approve, or report a finding with evidence Kratos can confirm."
        ),
    }
}

fn task_section(view: &TaskView) -> String {
    format!("# Task\n\n{}", view.request.trim())
}

fn user_words(view: &TaskView) -> Option<String> {
    let lines = bullets(
        view.constraints
            .iter()
            .cloned()
            .chain(view.requirements.iter().cloned())
            .chain(
                view.directions
                    .iter()
                    .map(|d| format!("To the {}: {}", d.role, d.text.trim())),
            ),
    );
    let text = sections([
        (!lines.is_empty()).then(|| format!("# What the user said\n\n{lines}")),
        amendments_text(view),
    ]);
    (!text.is_empty()).then_some(text)
}

fn rules_section(heading: &str, files: &[(&str, Option<&str>)]) -> Option<String> {
    let present: Vec<String> = files
        .iter()
        .filter_map(|(name, text)| text.map(|text| format!("## {name}\n\n{}", text.trim())))
        .collect();
    (!present.is_empty()).then(|| format!("{heading}\n\n{}", present.join("\n\n")))
}

fn instructions(view: &TaskView) -> Option<String> {
    rules_section("# Project instructions", &view.rules.instruction_files())
}

fn plan_section(view: &TaskView) -> Option<String> {
    let PlanState::Approved { record, conditions } = &view.plan else {
        return None;
    };
    let done = bullets(&record.plan.done_means);
    let scope = bullets(view.scope().patterns.iter().map(ScopePattern::as_str));
    Some(sections([
        Some(format!(
            "# The approved plan\n\nBuild: {}",
            record.plan.build.trim()
        )),
        Some(format!("Done means:\n{done}")),
        Some(format!("Files in scope:\n{scope}")),
        conditions
            .as_ref()
            .map(|text| format!("The user's conditions for the plan:\n{}", text.trim())),
    ]))
}

fn amendments_text(view: &TaskView) -> Option<String> {
    let lines = bullets(view.amendments.iter().map(|a| {
        let extra = if a.extra_scope.is_empty() {
            String::new()
        } else {
            format!(
                " Added to the scope: {}.",
                csv(a.extra_scope.iter().map(ScopePattern::as_str))
            )
        };
        let instructions = a.instructions.as_ref().map_or_else(String::new, |text| {
            format!("\n  The user's conditions: {}", text.trim())
        });
        format!("{}{extra}{instructions}", a.reason.trim())
    }));
    (!lines.is_empty()).then(|| format!("Changes the user allowed:\n{lines}"))
}

fn finding_line(finding: &Finding) -> String {
    let location = &finding.report.location;
    format!(
        "{} {} at {}:{}",
        finding.id, finding.report.class, location.path, location.line
    )
}

fn finding_text(finding: &Finding) -> String {
    let report = &finding.report;
    let evidence = if report.kind == Kind::Bug {
        format!(
            "Evidence, a command that exits non-zero on the reviewed commit: {}",
            report.evidence
        )
    } else {
        format!("Evidence, the rule it breaks: \"{}\"", report.evidence)
    };
    [
        format!(
            "## {}: {} ({})",
            finding.id,
            report.class,
            report.kind.as_str()
        ),
        format!(
            "Location: {}:{}",
            report.location.path, report.location.line
        ),
        format!("Problem: {}", report.problem),
        evidence,
        format!("Fixed when: {}", report.fixed_when),
    ]
    .join("\n")
}

fn outcome(status: &FindingStatus) -> String {
    match status {
        FindingStatus::Open { .. } => "confirmed, and it blocks".to_owned(),
        FindingStatus::Closed { how } => how.explanation().to_owned(),
        FindingStatus::Dropped { reason } => {
            let why = reason.why.explanation();
            let detail = reason.detail.trim();
            if detail.is_empty() {
                format!("dropped, because {why}")
            } else {
                format!("dropped, because {why}: {}", tail(detail, 300))
            }
        }
        FindingStatus::Listed { why } => why.explanation().to_owned(),
    }
}

fn tail(text: &str, limit: usize) -> String {
    let kept = tail_chars(text, limit);
    if kept.len() < text.len() {
        format!("...{kept}")
    } else {
        kept
    }
}

fn resolutions_text(resolutions: &[Resolution]) -> Option<String> {
    if resolutions.is_empty() {
        return None;
    }
    let lines: Vec<String> = resolutions
        .iter()
        .map(|resolution| match resolution {
            Resolution::Answered {
                question,
                answer,
                by,
            } => {
                let by = match by {
                    Answerer::Planner => "the planner",
                    Answerer::User => "the user",
                };
                format!(
                    "You asked: {}\nAnswer from {by}: {}",
                    question.trim(),
                    answer.trim()
                )
            }
            Resolution::PlanChanged {
                reason,
                allowed,
                instructions,
            } => {
                let verdict = if *allowed {
                    "The user allowed the plan change you asked for"
                } else {
                    "The user declined the plan change you asked for. Keep to the plan"
                };
                let extra = instructions
                    .as_deref()
                    .map(|text| format!(" The user adds: {}", text.trim()))
                    .unwrap_or_default();
                format!("{verdict} ({}).{extra}", reason.trim())
            }
        })
        .collect();
    Some(format!(
        "# Answers to your questions\n\n{}",
        lines.join("\n\n")
    ))
}

fn carried_text(carried: &[Direction]) -> Option<String> {
    if carried.is_empty() {
        return None;
    }
    let lines: Vec<String> = carried.iter().map(|d| d.text.trim().to_owned()).collect();
    Some(format!(
        "# Messages from the user\n\nThe user wrote to you while you were busy:\n\n{}",
        lines.join("\n\n")
    ))
}

const NEVER_GUESS: &str = "Never guess. When something is unclear or outside what you may decide, end your turn with status question and ask the user.";

fn plan_message(view: &TaskView, author: Role, feedback: Option<&str>) -> String {
    let intro = if author == Role::Planner {
        "You are the planner on a Kratos Team. You write the plan that an implementer follows and a reviewer checks the work against. You never write code, and you read the project without changing any file. Later you may answer a question from the implementer or the reviewer, or rule on a dispute between them."
    } else {
        "You are the implementer on a Kratos Team. A separate reviewer checks your work, and Kratos carries every message between you. Before you build, write the plan. Do not change any file."
    };
    let revising = match (&view.plan, feedback) {
        (PlanState::Drafted(record) | PlanState::Approved { record, .. }, Some(feedback)) => {
            Some(format!(
                "# The plan so far\n\nBuild: {}\nDone means: {}\nFiles in scope: {}\n\n# What the user wants changed\n\n{}",
                record.plan.build.trim(),
                record.plan.done_means.join("; "),
                csv(record.plan.scope.iter().map(ScopePattern::as_str)),
                feedback.trim()
            ))
        }
        (_, Some(feedback)) => Some(format!("# What the user wants\n\n{}", feedback.trim())),
        (_, None) => None,
    };
    sections([
        Some(intro.to_owned()),
        Some(task_section(view)),
        user_words(view),
        instructions(view),
        revising,
        Some(PLAN_FORMAT.to_owned()),
        Some(NEVER_GUESS.to_owned()),
    ])
}

const PLAN_FORMAT: &str = "# Your report\n\nExplore the code, then end your turn with the plan:\n- status: done when the plan is ready, blocked when something outside your control stops you, or question when you need an answer first.\n- build: what to build.\n- done_means: short statements a reviewer can check.\n- files_in_scope: the files the work may touch, as globs relative to the repository root such as src/login/**. Write ** only when every file is in scope.\nThe user reads the plan and approves it before any code is written.";

const IMPLEMENTER_INTRO: &str = "You are the implementer on a Kratos Team. A separate reviewer checks your work, and Kratos carries every message between you.";

const REPORT_REMINDER: &str =
    "When you finish, run your checks after your last edit, then end your turn with your report.";

const RESPONSES_RULE: &str = "In your report, answer each finding in responses with its id: fixed, or disputed with a reason. A dispute goes to the planner or the user, not to the reviewer.";

const IMPLEMENTER_REPORT: &str = "# Your report\n\nEnd your turn with your report:\n- status: done when the task is complete, blocked when something outside your control stops you, question when you need an answer before you can go on, or plan_change when the plan must change. Needing a file outside the plan's scope is a plan change. Do not widen the scope yourself.\n- summary: what changed and why, in a few sentences.\n- checks: each command you ran to verify the work, with its exit code.\n- responses: one entry for each finding Kratos sends you. Leave it empty until then.\n- added_probes: probe tests you were told to add. Leave it empty otherwise.\n- ask: fill in only when status is question or plan_change.";

const TAKEOVER_INTRO: &str = "You are the implementer on a Kratos Team, taking over this task from an earlier session that was cut off. Inspect this folder with git status, git diff, and git log before you change anything.";

fn implement_message(view: &TaskView, brief: &Brief, ctx: &PromptContext<'_>) -> String {
    let fresh = ctx.session == Session::Fresh;
    match brief {
        Brief::Start => fresh_implementer(view, IMPLEMENTER_INTRO, None),
        Brief::Planned if fresh => sections([
            Some(fresh_implementer(
                view,
                IMPLEMENTER_INTRO,
                plan_section(view),
            )),
            Some("The user approved the plan. Carry it out.".to_owned()),
        ]),
        Brief::Planned => sections([
            Some("The user approved the plan. Carry it out.".to_owned()),
            user_words(view),
            plan_section(view),
            Some(REPORT_REMINDER.to_owned()),
        ]),
        other => sections([
            fresh.then(|| fresh_implementer(view, TAKEOVER_INTRO, plan_section(view))),
            (!fresh).then(|| user_words(view)).flatten(),
            Some(brief_text(view, other)),
        ]),
    }
}

fn work_rules(view: &TaskView) -> String {
    format!(
        "# How to work

- Work only in this folder. It is a git worktree on branch {}.
- Do not commit. Kratos commits your work when you hand it off.
- Run the project's checks after your last edit. Kratos returns a handoff with a file changed after the last command you ran.
- Stay inside the agreed scope: the plan's files, or the task's when there is no plan. If you need more files, report plan_change and let the user decide.",
        view.branch
    )
}

fn fresh_implementer(view: &TaskView, intro: &str, plan: Option<String>) -> String {
    sections([
        Some(intro.to_owned()),
        Some(task_section(view)),
        user_words(view),
        Some(work_rules(view)),
        instructions(view),
        plan,
        Some(IMPLEMENTER_REPORT.to_owned()),
    ])
}

fn brief_text(view: &TaskView, brief: &Brief) -> String {
    match brief {
        Brief::Start | Brief::Planned => String::new(),
        Brief::Findings | Brief::Rulings { .. } => {
            let lead = match brief {
                Brief::Rulings { bugs } => format!(
                    "The disputed findings were ruled on. These are real, so fix them: {}.",
                    csv(bugs)
                ),
                _ => "The reviewer found these problems, and Kratos confirmed each one. Fix every instance of each class, not only the line named.".to_owned(),
            };
            sections([
                Some(lead),
                Some(finding_list(view)),
                probe_offer(view),
                Some(RESPONSES_RULE.to_owned()),
                Some(REPORT_REMINDER.to_owned()),
            ])
        }
        Brief::Direction { .. } | Brief::StepBack => {
            let lead = match brief {
                Brief::Direction { text } => format!("Direction from the user:\n\n{}", text.trim()),
                _ => STEP_BACK_TEXT.to_owned(),
            };
            sections([
                Some(lead),
                still_open(view),
                Some(REPORT_REMINDER.to_owned()),
            ])
        }
        Brief::KeepProbes { paths } => sections([
            Some(format!(
                "The user chose these probe tests to keep as permanent tests: {}. Add each to the project's tests, in the project's own style, and list each in added_probes with the place you put it. Change nothing else.",
                csv(paths)
            )),
            Some(REPORT_REMINDER.to_owned()),
        ]),
    }
}

fn still_open(view: &TaskView) -> Option<String> {
    view.open_findings().next().map(|_| {
        sections([
            Some(format!("These findings are still open. {RESPONSES_RULE}")),
            Some(finding_list(view)),
        ])
    })
}

fn finding_list(view: &TaskView) -> String {
    let mut open: Vec<&Finding> = view.open_findings().collect();
    open.sort_by_key(|f| f.rank());
    open.iter()
        .map(|finding| sections([Some(finding_text(finding)), history(finding)]))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn history(finding: &Finding) -> Option<String> {
    let FindingStatus::Open {
        attempts,
        diagnosis,
        ..
    } = &finding.status
    else {
        return None;
    };
    let diagnosis = diagnosis
        .as_deref()
        .map(|text| format!("The reviewer's diagnosis: {text}"));
    if *attempts == 0 {
        return diagnosis;
    }
    let tries = if *attempts == 1 {
        "You have tried to fix this once.".to_owned()
    } else {
        format!("You have tried to fix this {attempts} times.")
    };
    let rerun = (diagnosis.is_none() && finding.report.kind == Kind::Bug)
        .then(|| "Its evidence command still fails on your last commit.".to_owned());
    Some(
        [Some(tries), diagnosis, rerun]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn probe_offer(view: &TaskView) -> Option<String> {
    let ProbePolicy::Delegated { constraints } = &view.policy.probes else {
        return None;
    };
    let offered: Vec<String> = view
        .probes
        .iter()
        .filter(|probe| probe.status == ProbeStatus::Offered)
        .filter(|probe| {
            probe
                .origin
                .as_ref()
                .is_some_and(|origin| view.open_findings().any(|f| f.id == origin.finding))
        })
        .map(probe_text)
        .collect();
    Some(sections([
        Some(format!(
            "# Probe tests\n\nThe user lets you decide which of the reviewer's probe tests become permanent tests. You may add a probe only under these paths: {}. The user adds: {}\n\nKeep a probe only if it fails before your fix and passes after it. List each one you add in added_probes. Kratos checks every one.",
            csv(constraints.test_paths.iter().map(ScopePattern::as_str)),
            constraints.note.trim()
        )),
        (!offered.is_empty()).then(|| offered.join("\n\n")),
    ]))
}

const PROBE_SHOWN_CHARS: usize = 4000;

fn probe_text(probe: &Probe) -> String {
    let showed = probe
        .origin
        .as_ref()
        .filter(|origin| !origin.showed.is_empty())
        .map(|origin| {
            format!(
                "\nIt showed the bug with:\n{}",
                tail(origin.showed.trim(), 600)
            )
        })
        .unwrap_or_default();
    let content = match &probe.content {
        Some(captured) => {
            let shown: String = captured.text.chars().take(PROBE_SHOWN_CHARS).collect();
            let is_cut = captured.truncated || shown.len() < captured.text.len();
            let note = if is_cut { "\n(cut short)" } else { "" };
            format!("\n```text\n{shown}\n```{note}")
        }
        None => "\n(the file is not shown)".to_owned(),
    };
    format!("Probe {}{showed}{content}", probe.path)
}

fn answer_message(view: &TaskView, question: &Question) -> String {
    let record = (question.role == Role::Reviewer)
        .then(|| implementer_record(view))
        .flatten();
    sections([
        Some(format!(
            "You are the planner on a Kratos Team. The {} asked you a question. Answer it from the task, the plan, and the record below. You read the project without changing any file.",
            question.role
        )),
        Some(task_section(view)),
        user_words(view),
        plan_section(view),
        record,
        Some(format!(
            "# The question\n\nThe {} had done this so far: {}\n\nThe question: {}",
            question.role,
            question.summary.trim(),
            question.text.trim()
        )),
        Some(format!(
            "# Your report\n\nEnd your turn with status done and your answer in answer. {NEVER_GUESS} If your answer would contradict the plan, report plan_change."
        )),
    ])
}

fn implementer_record(view: &TaskView) -> Option<String> {
    let lines = bullets(view.rounds.iter().filter_map(|round| {
        round
            .report
            .as_ref()
            .map(|report| format!("Round {}: {}", round.n, report.summary.trim()))
    }));
    (!lines.is_empty()).then(|| format!("# What the implementer reported\n\n{lines}"))
}

fn ruling_message(view: &TaskView, disputed: &[FindingId]) -> String {
    let findings: Vec<String> = disputed
        .iter()
        .filter_map(|id| view.findings.iter().find(|f| f.id == *id))
        .map(|finding| {
            let reason = match &finding.status {
                FindingStatus::Open {
                    response: Some(ResponseOutcome::Disputed { reason }),
                    ..
                } => reason.trim().to_owned(),
                _ => String::new(),
            };
            sections([
                Some(finding_text(finding)),
                Some(format!("The implementer disputes it: {reason}")),
            ])
        })
        .collect();
    sections([
        Some("You are the planner on a Kratos Team. The implementer disputes these findings. Rule on each one: bug if the finding is real and the implementer must fix it, or not_bug if it is not. You read the project without changing any file.".to_owned()),
        Some(task_section(view)),
        user_words(view),
        plan_section(view),
        Some(format!("# Disputed findings\n\n{}", findings.join("\n\n"))),
        Some(format!("# Your report\n\nEnd your turn with status done and one entry in rulings for each disputed finding, with a reason. {NEVER_GUESS}")),
    ])
}

const REVIEWER_INTRO: &str = "You are the reviewer on a Kratos Team. Review one commit against the task, what the user said, and the approved plan. You see the implementer's work, never its conversation. If you need the implementer's reasons, ask a question. Do not guess at them.";

const SECURITY_INTRO: &str = "You are the security reviewer on a Kratos Team. The change for this task touches code that the project's security triggers watch, or it is large. Review the whole change for security problems only. You see the implementer's work, never its conversation.";

const REGRESSIONS_INTRO: &str = "You are the regressions reviewer on a Kratos Team. This change is large. Review the whole change for what it breaks that already worked: callers of changed code, changed contracts, removed behavior, and tests that no longer cover what they did. You see the implementer's work, never its conversation.";

fn review_message(view: &TaskView, job: &ReviewJob, ctx: &PromptContext<'_>) -> String {
    let (intro, focus) = match &job.pass {
        Pass::Standard => (REVIEWER_INTRO, None),
        Pass::Security { hits } => (SECURITY_INTRO, Some(security_focus(hits))),
        Pass::Regressions => (REGRESSIONS_INTRO, None),
    };
    let is_standard = matches!(job.pass, Pass::Standard);
    sections([
        Some(intro.to_owned()),
        Some(task_section(view)),
        user_words(view),
        plan_section(view),
        outside_scope_text(view),
        Some(what_to_review(view, job, ctx.diff_stat)),
        focus,
        rules_section("# Project rules", &view.rules.files()),
        is_standard.then(|| open_to_review(view)).flatten(),
        already_reported(view),
        Some(evidence_rules(ctx.platform)),
        Some(probe_rules(is_standard)),
        Some(REVIEW_REPORT.to_owned()),
    ])
}

fn what_to_review(view: &TaskView, job: &ReviewJob, diff_stat: &str) -> String {
    let whole = job.diff_base == view.base;
    let stat = diff_stat.trim_end();
    sections([
        Some("# What to review".to_owned()),
        Some(format!(
            "This folder is checked out at commit {}.",
            job.commit
        )),
        Some(
            if whole {
                "Review the whole change for this task:"
            } else {
                "Review what changed since the last review:"
            }
            .to_owned(),
        ),
        Some(format!("    git diff {} {}", job.diff_base, job.commit)),
        (!stat.trim().is_empty()).then(|| format!("```text\n{stat}\n```")),
        (!whole).then(|| "Also check every open finding below.".to_owned()),
    ])
}

fn outside_scope_text(view: &TaskView) -> Option<String> {
    let outside = view.outside_scope();
    (!outside.is_empty()).then(|| {
        format!(
            "# Changed files outside the agreed scope\n\nThe implementer changed these files, and the scope does not cover them. Judge each: a lockfile or a generated file is expected, and anything else is a finding.\n\n{}",
            bullets(&outside)
        )
    })
}

fn security_focus(hits: &[TriggerHit]) -> String {
    let why = if hits.is_empty() {
        "The change is large.".to_owned()
    } else {
        bullets(hits.iter().map(hit_text))
    };
    format!(
        "# Why this pass runs\n\n{why}\n\n# What to look for\n\n- Command execution: argument injection, shell interpolation, untrusted paths.\n- Files: path traversal, writes outside the intended folders, links.\n- Network: unvalidated hosts, missing TLS, listeners beyond localhost.\n- Secrets: credentials in code, logs, errors, or URLs.\n- Permissions and approvals: checks that can be skipped, and defaults that widen access.\n- Untrusted input that crosses a boundary without validation."
    )
}

fn hit_text(hit: &TriggerHit) -> String {
    match hit {
        TriggerHit::Path { glob, path } => format!("{path} matches the path trigger {glob}"),
        TriggerHit::Code {
            pattern,
            path,
            line,
        } => format!("{path} adds a line that matches /{pattern}/: {line}"),
    }
}

fn open_to_review(view: &TaskView) -> Option<String> {
    let open: Vec<&Finding> = view.open_findings().collect();
    if open.is_empty() {
        return None;
    }
    let how = "For each one, check its fixed-when and run its evidence again. If this commit does not fix it, list it in still_open with a diagnosis: what is still wrong, the evidence, and why the fix did not work. Kratos reruns a bug's evidence command itself, and the exit code decides. Any other finding you leave out counts as fixed.";
    let listed: Vec<String> = open
        .iter()
        .map(|finding| format!("{}\n{}", finding_text(finding), response_text(finding)))
        .collect();
    Some(format!(
        "# Open findings\n\n{how}\n\n{}",
        listed.join("\n\n")
    ))
}

fn response_text(finding: &Finding) -> String {
    match &finding.status {
        FindingStatus::Open {
            response: Some(ResponseOutcome::Fixed),
            ..
        } => "The implementer's response: fixed.".to_owned(),
        FindingStatus::Open {
            response: Some(ResponseOutcome::Disputed { reason }),
            ..
        } => format!("The implementer's response: disputed. {reason}"),
        _ => "The implementer's response: none.".to_owned(),
    }
}

fn already_reported(view: &TaskView) -> Option<String> {
    (!view.findings.is_empty()).then(|| {
        format!(
            "# Already reported\n\nDo not report these again.\n\n{}",
            bullets(view.findings.iter().map(|f| format!(
                "{}: {}",
                finding_line(f),
                outcome(&f.status)
            )),)
        )
    })
}

fn evidence_rules(platform: Platform) -> String {
    let shell = match platform {
        Platform::Windows => "PowerShell",
        Platform::Unix => "sh",
    };
    format!(
        "# Evidence\n\nKratos checks every important finding before the implementer sees it, and drops a finding it cannot confirm.\n- A bug's evidence is one {shell} command that exits non-zero on this commit. Kratos runs it in this folder after resetting tracked files to the commit, with a {} second limit. Untracked files you add, such as a probe test, stay for the run. A command that passes, times out, or is refused proves nothing.\n- A requirement's or constraint's evidence is a quote of at least {MIN_QUOTE_LEN} characters, copied exactly from the task, what the user said, the approved plan, AGENTS.md, CLAUDE.md, or REVIEW.md.\n- A location is a path relative to the repository root, and a line that exists in this commit.\n- Only important findings can block. Nits, pre-existing problems, and design opinions go to the user and never block. After round 1, a finding outside the lines changed since the last review was missed earlier, so it goes to the user and does not block.\n- Kratos shows the user the findings ranked by severity, so set severity and kind with care.",
        EVIDENCE_TIMEOUT.as_secs()
    )
}

fn probe_rules(is_standard: bool) -> String {
    let scope = if is_standard {
        ""
    } else {
        " Probes are for bugs you can show."
    };
    format!(
        "# Probe tests\n\nTo show a bug, you may write a test file in this folder and run it. Name each probe file in the finding's probes. Do not edit any implementation file: you only add probe files.{scope}"
    )
}

const REVIEW_REPORT: &str = "# Your report\n\nEnd your turn with your report:\n- status: done when you finished the review, blocked when only the user can decide (Kratos checks no finding then), or question when you need an answer first.\n- verdict: approve when nothing blocks, or changes_requested when an important finding blocks. Your verdict must agree with the findings Kratos confirms.\n- summary: start with the number of findings, and say plainly when there is nothing to fix.\n- findings: new findings only.\n- still_open: earlier findings this commit does not fix, each with a diagnosis.\n- ask: fill in only when status is question.";
