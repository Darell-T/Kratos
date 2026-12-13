use crate::evidence::EvidenceCheck;
use crate::facts::{EvidenceChecked, ProbePolicy, ProbeRun, ProbeRunOutcome};
use crate::fold::Rejection;
use crate::paths::RepoPath;
use crate::reports::{AddedProbe, ImplementerDone};
use crate::task_plan::{ProbeConstraints, Scope};
use crate::view::{
    Brief, Finding, Probe, ProbeOrigin, ProbeRejection, ProbeStatus, TaskView, Work,
};

impl TaskView {
    pub(crate) fn probes_problem(&self, work: &Work, done: &ImplementerDone) -> Option<String> {
        let picks = match work {
            Work::Implement {
                brief: Brief::KeepProbes { paths },
            } => Some(paths),
            _ => None,
        };
        let delegated = matches!(self.policy.probes, ProbePolicy::Delegated { .. });
        let added: Vec<&str> = done.added_probes.iter().map(|p| p.from.as_str()).collect();
        if picks.is_none() && !delegated {
            return (!added.is_empty())
                .then(|| "added_probes: you may not add probes now. Leave it empty.".to_owned());
        }
        if let Some(unknown) = added.iter().find(|from| !self.offers_probe(from)) {
            return Some(format!(
                "added_probes: {unknown} is not a probe the reviewer left."
            ));
        }
        let missing: Vec<&str> = picks
            .into_iter()
            .flatten()
            .map(String::as_str)
            .filter(|path| !added.contains(path))
            .collect();
        (!missing.is_empty()).then(|| {
            format!(
                "added_probes: add each probe the user chose. Missing: {}.",
                missing.join(", ")
            )
        })
    }

    pub(crate) fn offers_probe(&self, path: &str) -> bool {
        self.probes
            .iter()
            .any(|probe| probe.path == path && probe.status == ProbeStatus::Offered)
    }

    pub(crate) fn reject_offered_probes(&mut self, except: &[String], reason: ProbeRejection) {
        for probe in &mut self.probes {
            if probe.status == ProbeStatus::Offered && !except.contains(&probe.path) {
                probe.status = ProbeStatus::Rejected { reason };
            }
        }
    }

    pub(crate) fn apply_probe_runs(
        &mut self,
        added: &[AddedProbe],
        runs: &[ProbeRun],
    ) -> Result<(), Rejection> {
        for probe in added {
            let Some(run) = runs.iter().find(|run| run.from == probe.from) else {
                return Err(Rejection::InvalidFact(format!(
                    "committed has no probe run for {}",
                    probe.from
                )));
            };
            let status = self.judge_added_probe(probe, run);
            let Some(entry) = self.probes.iter_mut().find(|p| p.path == probe.from) else {
                return Err(Rejection::InvalidFact(format!(
                    "committed names {}, which is not a probe the reviewer left",
                    probe.from
                )));
            };
            entry.status = status;
        }
        Ok(())
    }

    fn judge_added_probe(&self, probe: &AddedProbe, run: &ProbeRun) -> ProbeStatus {
        let ProbePolicy::Delegated { constraints } = &self.policy.probes else {
            return Self::probe_by_run(probe, run);
        };
        match probe_copy_problem(constraints, &self.scope(), &probe.to) {
            Some(reason) => ProbeStatus::Rejected { reason },
            None => Self::probe_by_run(probe, run),
        }
    }

    fn probe_by_run(probe: &AddedProbe, run: &ProbeRun) -> ProbeStatus {
        match &run.outcome {
            ProbeRunOutcome::PassedBeforeFix => ProbeStatus::Rejected {
                reason: ProbeRejection::PassedBeforeTheFix,
            },
            ProbeRunOutcome::FailedAfterFix => ProbeStatus::Rejected {
                reason: ProbeRejection::FailedAfterTheFix,
            },
            ProbeRunOutcome::Verified { evidence } => ProbeStatus::Retained {
                as_path: probe.to.as_str().to_owned(),
                evidence: evidence.clone(),
            },
        }
    }

    pub(crate) fn reject_unadded_probes(&mut self) {
        if matches!(self.policy.probes, ProbePolicy::Delegated { .. }) {
            self.reject_offered_probes(&[], ProbeRejection::NotAdded);
        }
    }

    pub(crate) fn merge_probes(&mut self, checked: &EvidenceChecked, added: &[Finding]) {
        for capture in &checked.probes {
            let finding = added
                .iter()
                .find(|f| f.report.probes.contains(&capture.path));
            let origin = finding.map(|f| {
                let showed = match checked.checks.get(&f.id) {
                    Some(EvidenceCheck::Confirmed {
                        output: Some(output),
                        ..
                    }) => output.clone(),
                    _ => String::new(),
                };
                ProbeOrigin {
                    finding: f.id,
                    showed,
                }
            });
            let entry = Probe {
                path: capture.path.clone(),
                content: capture.content.clone(),
                origin,
                status: ProbeStatus::Offered,
            };
            match self.probes.iter_mut().find(|p| p.path == capture.path) {
                Some(existing) => {
                    existing.content = entry.content;
                    existing.origin = existing.origin.take().or(entry.origin);
                }
                None => self.probes.push(entry),
            }
        }
    }
}

fn probe_copy_problem(
    constraints: &ProbeConstraints,
    scope: &Scope,
    to: &RepoPath,
) -> Option<ProbeRejection> {
    let allowed = constraints
        .test_paths
        .iter()
        .any(|pattern| pattern.covers(to.as_str()));
    if !allowed {
        return Some(ProbeRejection::OutsideAllowedPaths);
    }
    (!scope.covers(to.as_str())).then_some(ProbeRejection::OutsideScope)
}
