use std::collections::BTreeMap;

use crate::evidence::{EvidenceCheck, Rerun, RerunVerdict};
use crate::facts::{ChangeSize, Depth, EvidenceChecked, FactSeq, ProbeRun, SecurityPass, Sha};
use crate::fold::Rejection;
use crate::reports::{
    FindingId, FindingReport, ImplementerDone, Kind, Response, ResponseOutcome, ReviewDone,
    RulingVerdict, RulingsDone, Severity, Verdict,
};
use crate::security_triggers::MAX_HITS;
use crate::view::{
    Activity, AfterCommit, Answerer, ApprovedBy, Brief, ClosedHow, FIX_ATTEMPTS, Finding,
    FindingStatus, FindingsPause, ListedWhy, Note, Pass, PassKind, Phase, Review, ReviewJob, Round,
    RulingRecord, TaskView, Turn, Waiting, Work,
};

struct Checking {
    turn: Turn,
    job: ReviewJob,
    report: ReviewDone,
}

struct Judged {
    all: Vec<Finding>,
    spoken_to: Vec<Finding>,
    reported: Vec<Finding>,
    blocking: Vec<FindingId>,
}

impl TaskView {
    pub(crate) fn responses_problem(&self, responses: &[Response]) -> Option<String> {
        let open: Vec<FindingId> = self.open_findings().map(|finding| finding.id).collect();
        let Coverage {
            missing,
            repeated,
            strangers,
        } = coverage(&open, responses.iter().map(|r| r.finding));
        let is_blank_dispute = |response: &Response| matches!(&response.outcome, ResponseOutcome::Disputed { reason } if crate::is_blank(reason));
        let unexplained: Vec<FindingId> = open
            .iter()
            .filter(|id| {
                responses
                    .iter()
                    .any(|r| r.finding == **id && is_blank_dispute(r))
            })
            .copied()
            .collect();
        problems([
            (!missing.is_empty()).then(|| {
                format!(
                    "Answer every open finding in responses. Missing: {}.",
                    id_list(&missing)
                )
            }),
            (!repeated.is_empty()).then(|| {
                format!(
                    "Answer each finding once. Answered more than once: {}.",
                    id_list(&repeated)
                )
            }),
            (!strangers.is_empty()).then(|| {
                format!(
                    "Answer only open findings. Not open: {}.",
                    id_list(&strangers)
                )
            }),
            (!unexplained.is_empty())
                .then(|| format!("Give a reason for each dispute: {}.", id_list(&unexplained))),
        ])
    }

    pub(crate) fn on_committed(
        self: Box<Self>,
        seq: FactSeq,
        commit: Sha,
        files: Vec<String>,
        size: ChangeSize,
        probe_runs: Vec<ProbeRun>,
    ) -> Result<Box<TaskView>, Rejection> {
        let (mut view, then) = self.take_committing()?;
        let report = match then {
            AfterCommit::Review { report } => Some(report),
            AfterCommit::Accept => None,
        };
        if let Some(report) = &report {
            view.apply_probe_runs(&report.added_probes, &probe_runs)?;
        }
        view.changed_files.extend(files.iter().cloned());
        view.rounds.push(Round {
            n: view.next_round(),
            commit: commit.clone(),
            report,
            files,
            size,
            reviews: Vec::new(),
        });
        view.dirty = false;
        let Some(report) = view.rounds.last().and_then(|round| round.report.as_ref()) else {
            return Ok(view.enter_approved(commit, ApprovedBy::User));
        };
        record_attempts(&mut view.findings, report);
        view.after_handoff(seq, commit)
    }

    fn take_committing(mut self: Box<Self>) -> Result<(Box<TaskView>, AfterCommit), Rejection> {
        match self.take_phase() {
            Phase::Active {
                activity: Activity::Committing { then, .. },
            } => Ok((self, then)),
            other => {
                self.phase = other;
                Err(self.misfit("committed"))
            }
        }
    }

    fn after_handoff(
        self: Box<Self>,
        seq: FactSeq,
        commit: Sha,
    ) -> Result<Box<TaskView>, Rejection> {
        let mut disputed: Vec<&Finding> = self
            .open_findings()
            .filter(|f| {
                matches!(
                    f.status,
                    FindingStatus::Open {
                        response: Some(ResponseOutcome::Disputed { .. }),
                        ..
                    }
                )
            })
            .collect();
        disputed.sort_by_key(|f| f.rank());
        let disputed: Vec<FindingId> = disputed.iter().map(|f| f.id).collect();
        if disputed.is_empty() {
            return self.begin_review(seq, commit);
        }
        if self.bindings.has_planner() {
            return self.begin_step(Work::Rule { disputed, commit }, seq);
        }
        Ok(self.waiting(Waiting::Ruling { disputed, commit }))
    }

    pub(crate) fn begin_review(
        self: Box<Self>,
        seq: FactSeq,
        commit: Sha,
    ) -> Result<Box<TaskView>, Rejection> {
        let thorough = self
            .rounds
            .iter()
            .any(|round| self.policy.large_change.depth_of(round.size) == Depth::Thorough);
        let job = ReviewJob {
            pass: Pass::Standard,
            commit,
            diff_base: self.standard_review_base().clone(),
            depth: if thorough {
                Depth::Thorough
            } else {
                Depth::Single
            },
        };
        self.begin_step(Work::Review { job }, seq)
    }

    pub(crate) fn enter_approved(
        mut self: Box<Self>,
        commit: Sha,
        by: ApprovedBy,
    ) -> Box<TaskView> {
        self.reject_unadded_probes();
        self.waiting(Waiting::Approved { commit, by })
    }

    pub(crate) fn on_rulings_done(
        mut self: Box<Self>,
        seq: FactSeq,
        turn: Turn,
        disputed: &[FindingId],
        commit: Sha,
        done: RulingsDone,
    ) -> Result<Box<TaskView>, Rejection> {
        if let Some(error) = rulings_problem(disputed, &done) {
            return Ok(self.retry_turn(turn, Note::InvalidReport { error }, seq));
        }
        let mut not_bug = Vec::new();
        for ruling in done.rulings {
            if ruling.verdict == RulingVerdict::NotBug {
                not_bug.push(ruling.finding);
            }
            self.rulings.push(RulingRecord {
                finding: ruling.finding,
                verdict: ruling.verdict,
                reason: ruling.reason,
                by: Answerer::Planner,
            });
        }
        self.apply_rulings(&not_bug, disputed, commit, seq)
    }

    pub(crate) fn apply_rulings(
        mut self: Box<Self>,
        not_bug: &[FindingId],
        disputed: &[FindingId],
        commit: Sha,
        seq: FactSeq,
    ) -> Result<Box<TaskView>, Rejection> {
        for finding in &mut self.findings {
            if not_bug.contains(&finding.id) {
                finding.status = FindingStatus::Closed {
                    how: ClosedHow::RuledNotBug,
                };
            }
        }
        let bugs: Vec<FindingId> = disputed
            .iter()
            .filter(|id| !not_bug.contains(id))
            .copied()
            .collect();
        if bugs.is_empty() {
            return self.begin_review(seq, commit);
        }
        self.begin_step(
            Work::Implement {
                brief: Brief::Rulings { bugs },
            },
            seq,
        )
    }

    fn take_checking(mut self: Box<Self>) -> Result<(Box<TaskView>, Checking), Rejection> {
        match self.take_phase() {
            Phase::Active {
                activity: Activity::Checking { turn, job, report },
            } => Ok((self, Checking { turn, job, report })),
            other => {
                self.phase = other;
                Err(self.misfit("evidence_checked"))
            }
        }
    }

    pub(crate) fn on_evidence_checked(
        self: Box<Self>,
        seq: FactSeq,
        checked: EvidenceChecked,
    ) -> Result<Box<TaskView>, Rejection> {
        let (mut view, Checking { turn, job, report }) = self.take_checking()?;
        let judged = view.judge(&job, &report, &checked)?;
        let accepted = match report.verdict {
            Verdict::Approve => judged.blocking.is_empty(),
            Verdict::ChangesRequested => !judged.blocking.is_empty(),
        };
        view.record_review(&job, &report, &checked, accepted)?;
        if !accepted {
            view.merge_probes(&checked, &[]);
            let note = Note::VerdictMismatch {
                verdict: report.verdict,
                findings: judged.spoken_to,
            };
            return Ok(view.retry_turn(turn, note, seq));
        }
        view.merge_probes(&checked, &judged.reported);
        view.findings = judged.all;
        if job.pass.kind() == PassKind::Standard {
            view.last_reviewed = Some(job.commit.clone());
        }
        if judged.blocking.is_empty() {
            view.after_approval(seq, &job)
        } else {
            view.after_blocking(seq, &job, &judged.blocking)
        }
    }

    fn judge(
        &self,
        job: &ReviewJob,
        report: &ReviewDone,
        checked: &EvidenceChecked,
    ) -> Result<Judged, Rejection> {
        let round = self.rounds.last().map_or(0, |round| round.n);
        let mut added = Vec::new();
        for (id, finding) in self.new_finding_ids(report) {
            added.push(Finding {
                id,
                round,
                pass: job.pass.kind(),
                report: finding.clone(),
                status: triage(id, finding, checked.checks.get(&id))?,
            });
        }
        let settled: Vec<Finding> = self
            .open_findings()
            .map(|finding| Finding {
                status: settle(finding, report, checked.rechecks.get(&finding.id)),
                ..finding.clone()
            })
            .collect();
        let mut findings: Vec<Finding> = self
            .findings
            .iter()
            .map(|finding| {
                settled
                    .iter()
                    .find(|s| s.id == finding.id)
                    .unwrap_or(finding)
                    .clone()
            })
            .collect();
        findings.extend(added.iter().cloned());
        let blocking = findings
            .iter()
            .filter(|f| f.is_open())
            .map(|f| f.id)
            .collect();
        let reviewed = settled.into_iter().chain(added.iter().cloned()).collect();
        Ok(Judged {
            all: findings,
            spoken_to: reviewed,
            reported: added,
            blocking,
        })
    }

    fn record_review(
        &mut self,
        job: &ReviewJob,
        report: &ReviewDone,
        checked: &EvidenceChecked,
        accepted: bool,
    ) -> Result<(), Rejection> {
        let Some(last) = self.rounds.last_mut() else {
            return Err(Rejection::InvalidFact(
                "evidence_checked has no round to record its review in".to_owned(),
            ));
        };
        last.reviews.push(Review {
            pass: job.pass.kind(),
            report: report.clone(),
            accepted,
            checks: checked.checks.clone(),
            rechecks: checked.rechecks.clone(),
            hits: checked.security_hits.clone(),
        });
        Ok(())
    }

    fn finish_pass(&mut self, job: &ReviewJob) {
        if job.pass.kind() != PassKind::Standard {
            self.passes_done.insert(job.pass.kind());
        }
    }

    fn after_blocking(
        mut self: Box<Self>,
        seq: FactSeq,
        job: &ReviewJob,
        blocking: &[FindingId],
    ) -> Result<Box<TaskView>, Rejection> {
        self.finish_pass(job);
        let ids = |select: &dyn Fn(&Finding) -> bool| -> Vec<FindingId> {
            let mut chosen: Vec<&Finding> = self
                .findings
                .iter()
                .filter(|f| blocking.contains(&f.id) && select(f))
                .collect();
            chosen.sort_by_key(|f| f.rank());
            chosen.iter().map(|f| f.id).collect()
        };
        let stuck = ids(
            &|f| matches!(f.status, FindingStatus::Open { attempts, .. } if attempts >= FIX_ATTEMPTS),
        );
        if !stuck.is_empty() {
            let why = FindingsPause::Stuck;
            return Ok(self.waiting(Waiting::Findings { why, ids: stuck }));
        }
        if self.rounds_left() == 0 {
            let why = FindingsPause::Cap;
            let ids = ids(&|_| true);
            return Ok(self.waiting(Waiting::Findings { why, ids }));
        }
        self.begin_step(
            Work::Implement {
                brief: Brief::Findings,
            },
            seq,
        )
    }

    fn after_approval(
        mut self: Box<Self>,
        seq: FactSeq,
        job: &ReviewJob,
    ) -> Result<Box<TaskView>, Rejection> {
        self.finish_pass(job);
        let Some(pass) = self.next_pass(job) else {
            return Ok(self.enter_approved(job.commit.clone(), ApprovedBy::Reviewer));
        };
        let next = ReviewJob {
            pass,
            commit: job.commit.clone(),
            diff_base: self.base.clone(),
            depth: job.depth,
        };
        self.begin_step(Work::Review { job: next }, seq)
    }

    fn next_pass(&self, job: &ReviewJob) -> Option<Pass> {
        let thorough = job.depth == Depth::Thorough;
        let regressions = || {
            (thorough && !self.passes_done.contains(&PassKind::Regressions))
                .then_some(Pass::Regressions)
        };
        match job.pass.kind() {
            PassKind::Standard => self.security_pass(thorough).or_else(regressions),
            PassKind::Security => regressions(),
            PassKind::Regressions => None,
        }
    }

    fn security_pass(&self, thorough: bool) -> Option<Pass> {
        if !self.scans_for_security() {
            return None;
        }
        let mut hits = Vec::new();
        for hit in self
            .rounds
            .iter()
            .flat_map(|round| &round.reviews)
            .filter(|review| review.pass == PassKind::Standard)
            .flat_map(|review| review.hits.iter().flatten())
        {
            if !hits.contains(hit) {
                hits.push(hit.clone());
                if hits.len() == MAX_HITS {
                    break;
                }
            }
        }
        (thorough || !hits.is_empty()).then_some(Pass::Security { hits })
    }

    pub(crate) fn scans_for_security(&self) -> bool {
        self.policy.security_pass == SecurityPass::On
            && !self.passes_done.contains(&PassKind::Security)
            && !self.triggers.is_empty()
    }
}

fn record_attempts(findings: &mut [Finding], report: &ImplementerDone) {
    for finding in findings {
        let FindingStatus::Open {
            attempts, response, ..
        } = &mut finding.status
        else {
            continue;
        };
        *response = report
            .responses
            .iter()
            .find(|r| r.finding == finding.id)
            .map(|r| r.outcome.clone());
        if matches!(response, Some(ResponseOutcome::Fixed)) {
            *attempts += 1;
        }
    }
}

fn triage(
    id: FindingId,
    report: &FindingReport,
    check: Option<&EvidenceCheck>,
) -> Result<FindingStatus, Rejection> {
    let listed = |why| Ok(FindingStatus::Listed { why });
    match (report.severity, report.kind) {
        (Severity::PreExisting, _) => return listed(ListedWhy::PreExisting),
        (Severity::Nit, _) => return listed(ListedWhy::Nit),
        (Severity::Important, Kind::Design) => return listed(ListedWhy::Design),
        (Severity::Important, _) => {}
    }
    match check {
        None => Err(Rejection::InvalidFact(format!(
            "finding {id} can block, so evidence_checked must carry its check"
        ))),
        Some(EvidenceCheck::Dropped { reason }) => Ok(FindingStatus::Dropped {
            reason: reason.clone(),
        }),
        Some(EvidenceCheck::Confirmed {
            inside_new_diff: false,
            ..
        }) => listed(ListedWhy::OutsideDiff),
        Some(EvidenceCheck::Confirmed { .. }) => Ok(FindingStatus::Open {
            attempts: 0,
            response: None,
            diagnosis: None,
        }),
    }
}

fn settle(finding: &Finding, report: &ReviewDone, rerun: Option<&Rerun>) -> FindingStatus {
    let claim = report
        .still_open
        .iter()
        .find(|entry| entry.finding == finding.id);
    let FindingStatus::Open {
        attempts, response, ..
    } = &finding.status
    else {
        return finding.status.clone();
    };
    let still_open = FindingStatus::Open {
        attempts: *attempts,
        response: response.clone(),
        diagnosis: claim.map(|entry| entry.diagnosis.clone()),
    };
    let fixed = FindingStatus::Closed {
        how: ClosedHow::Fixed,
    };
    let decisive = rerun.filter(|rerun| {
        finding.report.kind == Kind::Bug && rerun.verdict != RerunVerdict::Inconclusive
    });
    match decisive {
        Some(rerun) if rerun.verdict == RerunVerdict::Fails => still_open,
        Some(_) => fixed,
        None if claim.is_some() => still_open,
        None => fixed,
    }
}

fn rulings_problem(disputed: &[FindingId], done: &RulingsDone) -> Option<String> {
    let Coverage {
        missing,
        repeated,
        strangers,
    } = coverage(disputed, done.rulings.iter().map(|ruling| ruling.finding));
    problems([
        (!missing.is_empty()).then(|| {
            format!(
                "Rule on every disputed finding. Missing: {}.",
                id_list(&missing)
            )
        }),
        (!repeated.is_empty()).then(|| {
            format!(
                "Rule on each finding once. Ruled more than once: {}.",
                id_list(&repeated)
            )
        }),
        (!strangers.is_empty()).then(|| {
            format!(
                "Rule only on the disputed findings. Not disputed: {}.",
                id_list(&strangers)
            )
        }),
    ])
}

struct Coverage {
    missing: Vec<FindingId>,
    repeated: Vec<FindingId>,
    strangers: Vec<FindingId>,
}

fn coverage(expected: &[FindingId], given: impl IntoIterator<Item = FindingId>) -> Coverage {
    let mut counts: BTreeMap<FindingId, usize> = BTreeMap::new();
    for id in given {
        *counts.entry(id).or_default() += 1;
    }
    let count = |id: &FindingId| counts.get(id).copied().unwrap_or(0);
    Coverage {
        missing: expected
            .iter()
            .filter(|id| count(id) == 0)
            .copied()
            .collect(),
        repeated: expected
            .iter()
            .filter(|id| count(id) > 1)
            .copied()
            .collect(),
        strangers: counts
            .keys()
            .filter(|id| !expected.contains(id))
            .copied()
            .collect(),
    }
}

fn id_list(ids: &[FindingId]) -> String {
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    ids.join(", ")
}

fn problems(found: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let found: Vec<String> = found.into_iter().flatten().collect();
    (!found.is_empty()).then(|| found.join(" "))
}
