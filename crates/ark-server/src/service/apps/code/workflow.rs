//! Parse the typed handoffs. Only the host can advance an approval or an acceptance.
use super::*;
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Work {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) paths: Vec<String>,
    depends_on: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    design: String,
    tasks: Vec<Work>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    status: String,
    report: String,
    changes: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    path: String,
    content: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Findings {
    spec_compliant: bool,
    p0: u32,
    p1: u32,
    p2: u32,
    p3: u32,
    report: String,
}

fn parse<T: DeserializeOwned>(raw: &str) -> Result<T> {
    let raw = raw.trim();
    let body = raw
        .strip_prefix("```json")
        .or_else(|| raw.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .unwrap_or(raw);
    serde_json::from_str(body.trim())
        .map_err(|e| ArkError::model(format!("invalid stage result: {e}")))
}

pub(super) fn plan(raw: &str) -> Result<Plan> {
    let plan: Plan = parse(raw)?;
    if plan.design.trim().is_empty() || !(1..=16).contains(&plan.tasks.len()) {
        return Err(ArkError::validation("expected a design with 1 to 16 tasks"));
    }
    let mut ids = BTreeSet::new();
    let mut paths = BTreeMap::new();
    for work in &plan.tasks {
        if !identifier(&work.id)
            || work.title.trim().is_empty()
            || !(1..=24).contains(&work.paths.len())
            || work.depends_on.iter().any(|i| !ids.contains(i))
            || !ids.insert(work.id.clone())
        {
            return Err(ArkError::validation(
                "invalid task id, path list or dependency order",
            ));
        }
        for path in &work.paths {
            files::check_name(path)?;
            if paths
                .insert(path.to_lowercase(), path)
                .is_some_and(|old| old != path)
                || paths.len() > 48
            {
                return Err(ArkError::validation("ambiguous or excessive file scope"));
            }
        }
    }
    Ok(plan)
}

impl Run {
    pub(super) fn all_tasks_done(&self) -> bool {
        self.detail.summary.task_index >= self.detail.summary.task_count
    }

    fn design(&mut self, text: &str) -> Result<()> {
        let parsed = plan(text)?;
        self.tasks = parsed.tasks;
        self.detail.summary.task_count = self.tasks.len() as u32;
        self.detail.scope = self
            .tasks
            .iter()
            .flat_map(|w| w.paths.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.original = files::capture(&self.root(), &self.detail.scope)?;
        self.expected = self.original.clone();
        self.doc("tasks.json", serde_json::to_string_pretty(&self.tasks)?);
        self.doc("branch-scope.md", self.detail.scope.join("\n"));
        self.doc("design.md", parsed.design);
        self.go("design", "approval");
        Ok(())
    }

    pub(super) fn accept(&mut self, text: String) -> Result<()> {
        if text.trim().is_empty() || text.len() > 65536 {
            return Err(ArkError::model("empty or oversized stage output"));
        }
        match self.detail.summary.stage.as_str() {
            "spec" => {
                let incomplete = text.trim().ends_with("[NEEDS_CONTEXT]");
                self.doc("spec.md", text);
                if incomplete {
                    self.block("NEEDS_CONTEXT")
                } else {
                    self.go("spec", "approval")
                }
            }
            "context" => {
                self.doc("context.md", text);
                self.go("design", "running")
            }
            "design" => self.design(&text)?,
            "implement" | "fix" => self.propose(parse(&text)?)?,
            "review" => self.review(parse(&text)?)?,
            _ => return Err(ArkError::conflict("unexpected stage")),
        }
        Ok(())
    }

    fn propose(&mut self, result: Proposal) -> Result<()> {
        let s = &self.detail.summary;
        let repair = s.stage == "fix";
        let work = self.tasks.get(s.task_index as usize);
        let allowed = if repair {
            &self.detail.scope
        } else {
            &work
                .ok_or_else(|| ArkError::conflict("missing assigned task"))?
                .paths
        };
        if result.report.trim().is_empty() {
            return Err(ArkError::model("missing task report"));
        }
        let mut batch = BTreeMap::new();
        for change in result.changes {
            if !allowed.contains(&change.path)
                || change.content.len() as u64 > files::FILE_LIMIT
                || change.content.trim().is_empty()
                || change.content.contains('\0')
                || change.content.starts_with('\u{feff}')
                || batch.insert(change.path, change.content).is_some()
            {
                return Err(ArkError::validation(
                    "out-of-scope, empty or duplicate edit",
                ));
            }
        }
        let task = work.map(|w| w.id.as_str()).unwrap_or("review");
        let (report_path, result_path) = if repair {
            (
                format!("fix-log-{}.md", s.fixes),
                format!("fix-result-{}.json", s.fixes),
            )
        } else {
            (
                format!("tasks/{task}/report.md"),
                format!("tasks/{task}/result.json"),
            )
        };
        let outcome = serde_json::json!({"taskId":task,"attemptId":s.revision,"inputRevision":self.design_revision,
            "status":result.status,"paths":batch.keys().collect::<Vec<_>>(),"acceptanceStatus":"pending"});
        self.doc(&report_path, result.report);
        self.doc(&result_path, outcome.to_string());
        match result.status.as_str() {
            "DONE" | "DONE_WITH_CONCERNS" => {
                self.pending = batch;
                self.result_path = Some(result_path);
                self.test_passed = false;
            }
            "BLOCKED" | "NEEDS_CONTEXT" if batch.is_empty() => self.block(&result.status),
            _ => return Err(ArkError::model("invalid task status")),
        }
        Ok(())
    }

    pub(super) fn verified(&mut self, passed: bool, output: String) -> Result<()> {
        let evidence = format!("evidence/{}/test.log", self.detail.summary.revision);
        self.doc("verify.md", output.clone());
        self.doc(&evidence, output);
        let path = self
            .result_path
            .take()
            .ok_or_else(|| ArkError::conflict("missing handoff"))?;
        let mut value: serde_json::Value = serde_json::from_str(&self.detail.documents[&path])?;
        value["acceptanceStatus"] = if passed {
            "accepted".into()
        } else {
            "rejected".into()
        };
        value["evidence"] = evidence.into();
        self.doc(&path, value.to_string());
        self.test_passed = passed;
        if passed && !self.all_tasks_done() {
            self.detail.summary.task_index += 1;
            if !self.all_tasks_done() {
                self.go("implement", "running");
                return Ok(());
            }
        }
        self.go("review", "running");
        Ok(())
    }

    fn review(&mut self, review: Findings) -> Result<()> {
        if review.report.trim().is_empty() {
            return Err(ArkError::model("empty review"));
        }
        let blocking =
            !review.spec_compliant || review.p0 > 0 || review.p1 > 0 || !self.test_passed;
        let header = serde_json::json!({"hasBlockingIssues":blocking,"specCompliant":review.spec_compliant,
            "p0":review.p0,"p1":review.p1,"p2":review.p2,"p3":review.p3});
        self.doc(
            "review.md",
            format!("```json\n{header}\n```\n{}", review.report),
        );
        if !blocking && self.all_tasks_done() {
            self.go("done", "completed");
        } else if self.detail.summary.fixes >= self.detail.summary.max_fixes {
            self.block("repair limit reached");
        } else {
            self.detail.summary.fixes += 1;
            self.go("fix", "running");
        }
        Ok(())
    }

    fn approve(&mut self, current: &str, revision: u32) -> Result<()> {
        self.check_inputs()?;
        if current == "spec" {
            self.spec_revision = Some(revision);
            self.go("context", "running");
        } else if current == "design" && self.spec_revision.is_some() {
            files::compare(&self.root(), &self.expected)?;
            self.design_revision = Some(revision);
            self.go("implement", "running");
        } else {
            return Err(ArkError::conflict("invalid approval"));
        }
        Ok(())
    }

    pub(super) fn decide(&mut self, request: CodeRunRequest, code: &AppCode) -> Result<()> {
        if request.revision != Some(self.detail.summary.revision) {
            return Err(ArkError::conflict("outdated decision"));
        }
        let feedback = request
            .feedback
            .map(|text| valid_text(Some(text), 4000))
            .transpose()?;
        let current = self.detail.summary.stage.clone();
        let revision = self.detail.summary.revision;
        let status = self.detail.summary.status.as_str();
        let rebind = self.digest != code.digest;
        match request.action.as_str() {
            "approve" if status == "approval" && !rebind => {
                self.approve(&current, revision)?;
            }
            "revise" if status == "approval" && !rebind && feedback.is_some() => {
                self.check_inputs()?;
                if current == "design" {
                    self.expected.clear();
                    self.original.clear();
                    self.detail.scope.clear();
                    self.tasks.clear();
                    self.detail.summary.task_count = 0;
                }
                self.go(&current, "running");
            }
            "resume" if rebind && status != "completed" => {
                if code.run_directory != self.directory {
                    return Err(ArkError::conflict(
                        "run directory changed; create a new ticket",
                    ));
                }
                self.reset(code);
            }
            "retry_test"
                if matches!(status, "paused" | "blocked")
                    && !rebind
                    && self.test_started.is_some()
                    && current == "verify" =>
            {
                self.check_inputs()?;
                files::compare(&self.root(), &self.expected)?;
                self.test_started = None;
                self.go("verify", "running");
            }
            "resume" if matches!(status, "paused" | "blocked") && self.test_started.is_none() => {
                self.check_inputs()?;
                if self.detail.error.as_deref() == Some("NEEDS_CONTEXT") && feedback.is_none() {
                    return Err(ArkError::validation("feedback required"));
                }
                if current == "review"
                    && self.detail.error.as_deref() == Some("repair limit reached")
                {
                    return Err(ArkError::conflict(
                        "repair limit reached; start a new ticket",
                    ));
                }
                if self.pending.is_empty() {
                    files::compare(&self.root(), &self.expected)?
                }
                self.go(&current, "running");
            }
            _ => return Err(ArkError::conflict("decision not available")),
        }
        if let Some(text) = feedback.as_ref() {
            self.feedback.push(text.clone());
        }
        self.detail.error = None;
        self.doc(
            &format!("decisions/{revision}.json"),
            serde_json::json!({
                "decision":request.action,"stage":current,"revision":revision,
                "digest":self.digest,"at":chrono::Utc::now(),"feedback":feedback
            })
            .to_string(),
        );
        Ok(())
    }
}
