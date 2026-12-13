use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;
use std::sync::LazyLock;

use kratos_protocol::TurnChanges;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::task_plan::{PlanChangeRequest, ScopePattern, TaskPlan};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[schemars(with = "String")]
#[serde(try_from = "String", into = "String")]
pub struct FindingId(NonZeroU32);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a finding id like F1")]
pub struct FindingIdError(pub String);

impl FindingId {
    pub fn new(number: u32) -> Option<FindingId> {
        NonZeroU32::new(number).map(FindingId)
    }

    pub fn number(self) -> u32 {
        self.0.get()
    }

    pub(crate) fn nth(position: usize) -> FindingId {
        let number = u32::try_from(position.saturating_add(1)).unwrap_or(u32::MAX);
        FindingId(NonZeroU32::new(number).unwrap_or(NonZeroU32::MAX))
    }
}

impl FromStr for FindingId {
    type Err = FindingIdError;

    fn from_str(text: &str) -> Result<FindingId, FindingIdError> {
        let digits = text.strip_prefix('F').filter(|digits| {
            digits.bytes().all(|byte| byte.is_ascii_digit()) && !digits.starts_with('0')
        });
        digits
            .and_then(|digits| digits.parse().ok())
            .and_then(FindingId::new)
            .ok_or_else(|| FindingIdError(text.to_owned()))
    }
}

impl TryFrom<String> for FindingId {
    type Error = FindingIdError;

    fn try_from(text: String) -> Result<FindingId, FindingIdError> {
        text.parse()
    }
}

impl From<FindingId> for String {
    fn from(id: FindingId) -> String {
        id.to_string()
    }
}

impl fmt::Display for FindingId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "F{}", self.0)
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Important,
    PreExisting,
    Nit,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Bug,
    Constraint,
    Requirement,
    Design,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Bug => "bug",
            Kind::Constraint => "constraint",
            Kind::Requirement => "requirement",
            Kind::Design => "design",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Location {
    #[schemars(description = "/// Relative to the repository root.")]
    pub path: String,
    #[schemars(description = "/// The line number, counting from 1.")]
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "/// One new finding, in the spec's format.")]
#[serde(deny_unknown_fields)]
pub struct FindingReport {
    #[schemars(
        description = "/// important blocks the work. nit is a small point. pre_existing means the problem was there /// before this task."
    )]
    pub severity: Severity,
    #[schemars(
        description = "/// bug: a command shows it. constraint and requirement: the task or the rules say so. design: /// an opinion."
    )]
    pub kind: Kind,
    #[schemars(
        description = "/// A short name for the kind of mistake, so every instance of it gets fixed."
    )]
    pub class: String,
    pub location: Location,
    #[schemars(description = "/// What goes wrong, and for whom.")]
    pub problem: String,
    #[schemars(
        description = "/// For a bug, one shell command that exits non-zero on the reviewed commit. For a requirement /// or constraint, a quote of at least 12 characters from the task, the approved plan, the /// user's directions, AGENTS.md, CLAUDE.md, or REVIEW.md."
    )]
    pub evidence: String,
    #[schemars(description = "/// The condition that shows the finding is fixed.")]
    pub fixed_when: String,
    #[schemars(
        description = "/// Paths of the probe test files that show this finding, or an empty list. Kratos copies them /// into the record, and the approval report lists each with the output that showed the bug."
    )]
    pub probes: Vec<String>,
}

impl FindingReport {
    pub(crate) fn can_block(&self) -> bool {
        self.severity == Severity::Important && self.kind != Kind::Design
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub command: String,
    pub exit_code: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "/// A probe the implementer added to the project. The reviewer's file `from` now lives at `to`."
)]
#[serde(deny_unknown_fields)]
pub struct AddedProbe {
    pub from: String,
    pub to: crate::paths::RepoPath,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResponseOutcome {
    Fixed,
    Disputed { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub finding: FindingId,
    pub outcome: ResponseOutcome,
}

impl JsonSchema for Response {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Response".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let finding_id = generator.subschema_for::<FindingId>();
        schemars::json_schema!({
            "type": "object",
            "properties": {
                "finding_id": finding_id,
                "response": {
                    "type": "string",
                    "enum": ["fixed", "disputed"],
                    "description": "/// fixed or disputed."
                },
                "reason": {
                    "type": "string",
                    "description": "/// Why you dispute the finding. \"\" for a fix."
                }
            },
            "required": ["finding_id", "response", "reason"],
            "additionalProperties": false
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplementerDone {
    pub summary: String,
    pub checks: Vec<Check>,
    pub responses: Vec<Response>,
    pub added_probes: Vec<AddedProbe>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Approve,
    ChangesRequested,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Approve => "approve",
            Verdict::ChangesRequested => "changes_requested",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StillOpen {
    #[serde(alias = "finding_id")]
    #[schemars(rename = "finding_id")]
    pub finding: FindingId,
    #[schemars(
        description = "/// What is still wrong, the evidence, and why the earlier fix did not work."
    )]
    pub diagnosis: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDone {
    pub verdict: Verdict,
    pub summary: String,
    pub findings: Vec<FindingReport>,
    pub still_open: Vec<StillOpen>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerDone {
    pub answer: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RulingVerdict {
    Bug,
    NotBug,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ruling {
    #[serde(alias = "finding_id")]
    #[schemars(rename = "finding_id")]
    pub finding: FindingId,
    #[serde(alias = "ruling")]
    #[schemars(
        rename = "ruling",
        description = "/// bug: the finding is real, and the implementer must fix it. not_bug: the finding is not a /// bug."
    )]
    pub verdict: RulingVerdict,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulingsDone {
    pub rulings: Vec<Ruling>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Report<T> {
    Finished {
        done: T,
    },
    Blocked {
        summary: String,
    },
    Question {
        summary: String,
        question: String,
    },
    PlanChange {
        summary: String,
        request: PlanChangeRequest,
    },
    Invalid {
        error: String,
        raw: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reported {
    Plan {
        report: Report<TaskPlan>,
    },
    Implementer {
        report: Report<ImplementerDone>,
        changes: TurnChanges,
    },
    Review {
        report: Report<ReviewDone>,
    },
    Answer {
        report: Report<AnswerDone>,
    },
    Rulings {
        report: Report<RulingsDone>,
    },
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
    Plan,
    Implementer,
    Review,
    Answer,
    Rulings,
}

impl Reported {
    pub fn kind(&self) -> ReportKind {
        match self {
            Reported::Plan { .. } => ReportKind::Plan,
            Reported::Implementer { .. } => ReportKind::Implementer,
            Reported::Review { .. } => ReportKind::Review,
            Reported::Answer { .. } => ReportKind::Answer,
            Reported::Rulings { .. } => ReportKind::Rulings,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FinalReply {
    Missing,
    Text(String),
    Json(Value),
}

impl FinalReply {
    fn raw(&self) -> String {
        match self {
            FinalReply::Missing => String::new(),
            FinalReply::Text(text) => text.clone(),
            FinalReply::Json(value) => value.to_string(),
        }
    }
}

pub fn parse_report(kind: ReportKind, reply: &FinalReply, changes: &TurnChanges) -> Reported {
    let json = reply_json(reply);
    let raw = reply.raw();
    match kind {
        ReportKind::Plan => Reported::Plan {
            report: read_or_invalid(json, raw, read_wire::<PlanWire>),
        },
        ReportKind::Implementer => Reported::Implementer {
            report: read_or_invalid(json, raw, read_wire::<ImplementerWire>),
            changes: changes.clone(),
        },
        ReportKind::Review => Reported::Review {
            report: read_or_invalid(json, raw, read_wire::<ReviewWire>),
        },
        ReportKind::Answer => Reported::Answer {
            report: read_or_invalid(json, raw, read_wire::<AnswerWire>),
        },
        ReportKind::Rulings => Reported::Rulings {
            report: read_or_invalid(json, raw, read_wire::<RulingsWire>),
        },
    }
}

fn read_or_invalid<T>(
    json: Result<Value, String>,
    raw: String,
    read: fn(Value) -> Result<Report<T>, String>,
) -> Report<T> {
    json.and_then(read)
        .unwrap_or_else(|error| Report::Invalid { error, raw })
}

fn reply_json(reply: &FinalReply) -> Result<Value, String> {
    match reply {
        FinalReply::Missing => Err("The turn ended without a report.".to_owned()),
        FinalReply::Text(text) => {
            serde_json::from_str(text).map_err(|_| "The report is not valid JSON.".to_owned())
        }
        FinalReply::Json(value) => Ok(value.clone()),
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Status {
    Done,
    Blocked,
    Question,
    PlanChange,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(
    description = "/// The fields every report carries for the ways a turn can stop short of finishing."
)]
#[serde(deny_unknown_fields)]
struct AskWire {
    #[schemars(
        description = "/// Fill in only when status is question: the one question you need answered. Otherwise \"\"."
    )]
    question: String,
    #[schemars(
        description = "/// Fill in only when status is plan_change: why the plan must change. Otherwise \"\"."
    )]
    plan_change_reason: String,
    #[schemars(
        description = "/// Fill in only when status is plan_change: extra files you need in scope, as globs. Otherwise /// []."
    )]
    plan_change_scope: Vec<String>,
}

#[derive(Clone, Copy)]
enum PlanChangeAccess {
    Allowed,
    NotAvailable,
}

struct Header {
    status: Status,
    summary: String,
    ask: AskWire,
}

trait WireReport: serde::de::DeserializeOwned + JsonSchema {
    type Done;
    const PLAN_CHANGE: PlanChangeAccess;
    fn split(self) -> (Header, impl FnOnce() -> Result<Self::Done, String>);
}

fn read_wire<W: WireReport>(value: Value) -> Result<Report<W::Done>, String> {
    let wire: W = from_value(value)?;
    let (header, finish) = wire.split();
    require_text("summary", &header.summary)?;
    match (header.status, W::PLAN_CHANGE) {
        (Status::Done, _) => finish().map(|done| Report::Finished { done }),
        (Status::Blocked, _) => Ok(Report::Blocked {
            summary: header.summary,
        }),
        (Status::Question, _) => {
            require_text("ask.question", &header.ask.question).map(|()| Report::Question {
                summary: header.summary,
                question: header.ask.question,
            })
        }
        (Status::PlanChange, PlanChangeAccess::NotAvailable) => Err(
            "status: plan_change is not available for this report. Use question or blocked."
                .to_owned(),
        ),
        (Status::PlanChange, PlanChangeAccess::Allowed) => plan_change(header.summary, header.ask),
    }
}

fn plan_change<T>(summary: String, ask: AskWire) -> Result<Report<T>, String> {
    require_text("ask.plan_change_reason", &ask.plan_change_reason)?;
    let extra_scope = scope_patterns("ask.plan_change_scope", &ask.plan_change_scope)?;
    Ok(Report::PlanChange {
        summary,
        request: PlanChangeRequest {
            reason: ask.plan_change_reason,
            extra_scope,
        },
    })
}

fn require_text(field: &str, text: &str) -> Result<(), String> {
    if crate::is_blank(text) {
        return Err(format!("{field}: must not be blank"));
    }
    Ok(())
}

fn scope_patterns(field: &str, globs: &[String]) -> Result<Vec<ScopePattern>, String> {
    globs
        .iter()
        .map(|glob| ScopePattern::new(glob).map_err(|error| format!("{field}: {error}")))
        .collect()
}

fn finding_id(field: &str, text: &str) -> Result<FindingId, String> {
    text.parse().map_err(|error| format!("{field}: {error}"))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanWire {
    #[schemars(
        description = "/// done: the plan is ready. blocked: something outside your control stops you. question: you /// need an answer first. Never guess when something is unclear."
    )]
    status: Status,
    #[schemars(description = "/// What you did, in a sentence.")]
    summary: String,
    #[schemars(description = "/// What to build.")]
    build: String,
    #[schemars(
        description = "/// What done means, as short statements a reviewer can check. Empty unless status is done."
    )]
    done_means: Vec<String>,
    #[schemars(
        description = "/// The files the work may touch, as globs relative to the repository root such as src/login/**. /// Empty unless status is done. Write ** only when every file is in scope."
    )]
    files_in_scope: Vec<String>,
    ask: AskWire,
}

impl WireReport for PlanWire {
    type Done = TaskPlan;
    const PLAN_CHANGE: PlanChangeAccess = PlanChangeAccess::NotAvailable;

    fn split(self) -> (Header, impl FnOnce() -> Result<TaskPlan, String>) {
        let header = Header {
            status: self.status,
            summary: self.summary,
            ask: self.ask,
        };
        (header, move || {
            let scope = scope_patterns("files_in_scope", &self.files_in_scope)?;
            TaskPlan::new(self.build, self.done_means, scope).map_err(|problem| problem.to_string())
        })
    }
}

fn deserialize_responses<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Response>, D::Error> {
    Vec::<serde_json::Map<String, Value>>::deserialize(deserializer)?
        .into_iter()
        .map(wire_response)
        .collect::<Result<Vec<_>, _>>()
        .map_err(serde::de::Error::custom)
}

fn take_str(map: &mut serde_json::Map<String, Value>, key: &str) -> Result<String, String> {
    let value = map
        .remove(key)
        .ok_or_else(|| format!("missing field `{key}`"))?;
    from_value(value)
}

fn wire_response(mut map: serde_json::Map<String, Value>) -> Result<Response, String> {
    let finding = take_str(&mut map, "finding_id")?;
    let response = take_str(&mut map, "response")?;
    let reason = take_str(&mut map, "reason")?;
    if let Some(extra) = map.keys().next() {
        return Err(format!("unknown field `{extra}`"));
    }
    let outcome = match response.as_str() {
        "fixed" => ResponseOutcome::Fixed,
        "disputed" => ResponseOutcome::Disputed { reason },
        other => {
            return Err(format!(
                "unknown variant `{other}`, expected `fixed` or `disputed`"
            ));
        }
    };
    finding_id("responses.finding_id", &finding).map(|finding| Response { finding, outcome })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ImplementerWire {
    #[schemars(
        description = "/// done: the work is complete. blocked: something outside your control stops you. question: you /// need an answer before you can go on. plan_change: the plan must change, most often because /// the work needs more files than the plan allows."
    )]
    status: Status,
    #[schemars(description = "/// What changed and why, in a few sentences.")]
    summary: String,
    #[schemars(
        description = "/// The commands you ran to verify the work, each with its exit code."
    )]
    checks: Vec<Check>,
    #[schemars(
        description = "/// One entry per open finding Kratos sent you. Empty before the first review."
    )]
    #[serde(deserialize_with = "deserialize_responses")]
    responses: Vec<Response>,
    #[schemars(
        description = "/// Probe tests you added to the project. Empty unless you were told you may."
    )]
    added_probes: Vec<AddedProbe>,
    ask: AskWire,
}

impl WireReport for ImplementerWire {
    type Done = ImplementerDone;
    const PLAN_CHANGE: PlanChangeAccess = PlanChangeAccess::Allowed;

    fn split(self) -> (Header, impl FnOnce() -> Result<ImplementerDone, String>) {
        let header = Header {
            status: self.status,
            summary: self.summary.clone(),
            ask: self.ask,
        };
        (header, move || {
            Ok(ImplementerDone {
                summary: self.summary,
                checks: self.checks,
                responses: self.responses,
                added_probes: self.added_probes,
            })
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReviewWire {
    #[schemars(
        description = "/// done: you finished the review. blocked: only the user can decide, and Kratos will not check /// any finding. question: you need an answer first, for example about the reasons for a change."
    )]
    status: Status,
    #[schemars(
        description = "/// Starts with the number of findings, and says plainly when there is nothing to fix."
    )]
    summary: String,
    #[schemars(
        description = "/// approve when nothing blocks, or changes_requested when an important finding blocks. Your /// verdict must agree with the findings Kratos confirms. Ignored unless status is done."
    )]
    verdict: Verdict,
    #[schemars(description = "/// New findings only.")]
    findings: Vec<FindingReport>,
    #[schemars(
        description = "/// Earlier findings that this commit does not fix, each with a diagnosis."
    )]
    still_open: Vec<StillOpen>,
    ask: AskWire,
}

impl WireReport for ReviewWire {
    type Done = ReviewDone;
    const PLAN_CHANGE: PlanChangeAccess = PlanChangeAccess::NotAvailable;

    fn split(self) -> (Header, impl FnOnce() -> Result<ReviewDone, String>) {
        let header = Header {
            status: self.status,
            summary: self.summary.clone(),
            ask: self.ask,
        };
        (header, move || {
            for entry in &self.still_open {
                require_text("still_open.diagnosis", &entry.diagnosis)?;
            }
            Ok(ReviewDone {
                verdict: self.verdict,
                summary: self.summary,
                findings: self.findings,
                still_open: self.still_open,
            })
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnswerWire {
    #[schemars(
        description = "/// done: you answered. blocked: something outside your control stops you. question: you cannot /// answer without the user. Never guess. plan_change: your answer would contradict the plan."
    )]
    status: Status,
    summary: String,
    #[schemars(description = "/// Your answer to the question. Empty unless status is done.")]
    answer: String,
    ask: AskWire,
}

impl WireReport for AnswerWire {
    type Done = AnswerDone;
    const PLAN_CHANGE: PlanChangeAccess = PlanChangeAccess::Allowed;

    fn split(self) -> (Header, impl FnOnce() -> Result<AnswerDone, String>) {
        let header = Header {
            status: self.status,
            summary: self.summary,
            ask: self.ask,
        };
        (header, move || {
            require_text("answer", &self.answer)?;
            Ok(AnswerDone {
                answer: self.answer,
            })
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RulingsWire {
    #[schemars(
        description = "/// done: you ruled on every disputed finding. blocked: something outside your control stops /// you. question: you cannot rule without the user. Never guess. plan_change: your ruling would /// contradict the plan."
    )]
    status: Status,
    summary: String,
    #[schemars(
        description = "/// One ruling for each disputed finding. Empty unless status is done."
    )]
    rulings: Vec<Ruling>,
    ask: AskWire,
}

impl WireReport for RulingsWire {
    type Done = RulingsDone;
    const PLAN_CHANGE: PlanChangeAccess = PlanChangeAccess::Allowed;

    fn split(self) -> (Header, impl FnOnce() -> Result<RulingsDone, String>) {
        let header = Header {
            status: self.status,
            summary: self.summary,
            ask: self.ask,
        };
        (header, move || {
            for ruling in &self.rulings {
                require_text("rulings.reason", &ruling.reason)?;
            }
            Ok(RulingsDone {
                rulings: self.rulings,
            })
        })
    }
}

fn from_value<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| error.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    #[error("report schema {at} uses {keyword}, which the providers' strict mode does not accept")]
    BannedKeyword { at: String, keyword: String },
    #[error("report schema {at} has optional properties: {properties:?}")]
    OptionalProperties { at: String, properties: Vec<String> },
    #[error("report schema {at} allows extra properties")]
    ExtraProperties { at: String },
    #[error("report schema {at} has a type the providers' strict mode does not accept")]
    UnsupportedType { at: String },
}

const BANNED_KEYWORDS: [&str; 9] = [
    "anyOf",
    "oneOf",
    "allOf",
    "$ref",
    "$defs",
    "minLength",
    "maxLength",
    "pattern",
    "format",
];

pub fn strict_json_schema<T: JsonSchema>() -> Result<Value, SchemaError> {
    let settings = schemars::generate::SchemaSettings::draft2020_12().with(|settings| {
        settings.inline_subschemas = true;
    });
    let root = schemars::SchemaGenerator::new(settings).into_root_schema_for::<T>();
    let mut schema = serde_json::to_value(&root).unwrap_or(Value::Null);
    if let Some(object) = schema.as_object_mut() {
        object.remove("$schema");
    }
    strict_node(schema, "#")
}

fn strict_node(node: Value, at: &str) -> Result<Value, SchemaError> {
    let Value::Object(mut object) = node else {
        return Err(SchemaError::UnsupportedType { at: at.to_owned() });
    };
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if kind.as_deref() == Some("integer") {
        ["format", "minimum", "maximum"]
            .into_iter()
            .for_each(|key| {
                object.remove(key);
            });
    }
    if let Some(keyword) = BANNED_KEYWORDS
        .iter()
        .find(|key| object.contains_key(**key))
    {
        return Err(SchemaError::BannedKeyword {
            at: at.to_owned(),
            keyword: (*keyword).to_owned(),
        });
    }
    match kind.as_deref() {
        Some("object") => strict_object(object, at),
        Some("array") => {
            let items = object.remove("items").unwrap_or(Value::Null);
            object.insert(
                "items".to_owned(),
                strict_node(items, &format!("{at}/items"))?,
            );
            Ok(Value::Object(object))
        }
        Some("string" | "integer" | "boolean") => Ok(Value::Object(object)),
        _ => Err(SchemaError::UnsupportedType { at: at.to_owned() }),
    }
}

fn strict_object(
    mut object: serde_json::Map<String, Value>,
    at: &str,
) -> Result<Value, SchemaError> {
    if object.get("additionalProperties") != Some(&Value::Bool(false)) {
        return Err(SchemaError::ExtraProperties { at: at.to_owned() });
    }
    let properties = match object.remove("properties") {
        Some(Value::Object(properties)) => properties,
        _ => serde_json::Map::new(),
    };
    let required: Vec<&str> = object
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let optional: Vec<String> = properties
        .keys()
        .filter(|name| !required.contains(&name.as_str()))
        .cloned()
        .collect();
    if !optional.is_empty() {
        return Err(SchemaError::OptionalProperties {
            at: at.to_owned(),
            properties: optional,
        });
    }
    let strict = properties
        .into_iter()
        .map(|(name, property)| {
            strict_node(property, &format!("{at}/{name}")).map(|node| (name, node))
        })
        .collect::<Result<serde_json::Map<_, _>, _>>()?;
    object.insert("properties".to_owned(), Value::Object(strict));
    Ok(Value::Object(object))
}

pub fn report_json_schema(kind: ReportKind) -> &'static Value {
    static SCHEMAS: LazyLock<[Value; 5]> = LazyLock::new(|| {
        [
            wire_schema::<PlanWire>(ReportKind::Plan),
            wire_schema::<ImplementerWire>(ReportKind::Implementer),
            wire_schema::<ReviewWire>(ReportKind::Review),
            wire_schema::<AnswerWire>(ReportKind::Answer),
            wire_schema::<RulingsWire>(ReportKind::Rulings),
        ]
    });
    match kind {
        ReportKind::Plan => &SCHEMAS[0],
        ReportKind::Implementer => &SCHEMAS[1],
        ReportKind::Review => &SCHEMAS[2],
        ReportKind::Answer => &SCHEMAS[3],
        ReportKind::Rulings => &SCHEMAS[4],
    }
}

fn wire_schema<T: JsonSchema>(kind: ReportKind) -> Value {
    strict_json_schema::<T>().unwrap_or_else(|error| {
        panic!("the {kind:?} report schema is outside the strict subset: {error}")
    })
}
