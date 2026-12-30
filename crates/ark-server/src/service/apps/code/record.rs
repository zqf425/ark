//! Host records are authoritative. The project copy is an inspectable export
//! and cannot grant permission or determine which attempt gets resumed.
use super::*;
use ark_common::ThreadId;
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Run {
    pub(super) plugin: String,
    pub(super) digest: String,
    pub(super) directory: String,
    pub(super) detail: CodeRunDetail,
    pub(super) spec_revision: Option<u32>,
    pub(super) design_revision: Option<u32>,
    pub(super) feedback: Vec<String>,
    pub(super) tasks: Vec<workflow::Work>,
    pub(super) original: files::Snapshot,
    pub(super) expected: files::Snapshot,
    pub(super) pending: BTreeMap<String, String>,
    pub(super) result_path: Option<String>,
    pub(super) test_passed: bool,
    #[serde(default)]
    pub(super) test_started: Option<u32>,
    // Stable absolute path for all I/O, including Windows verbatim roots.
    workspace: PathBuf,
}

pub(super) struct Intake {
    pub(super) workspace: PathBuf,
    pub(super) ticket: String,
    pub(super) text: String,
    pub(super) command: String,
}

impl Run {
    pub(super) fn new(input: Intake, plugin: String, code: &AppCode, thread_id: ThreadId) -> Self {
        let workspace = ark_common::path::strip_verbatim(&input.workspace.to_string_lossy());
        let summary = CodeRunSummary {
            id: RunId::new(),
            ticket: input.ticket,
            stage: "spec".into(),
            status: "running".into(),
            revision: 1,
            task_index: 0,
            task_count: 0,
            fixes: 0,
            max_fixes: code.max_fixes,
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        let detail = CodeRunDetail {
            summary,
            thread_id,
            workspace,
            intake: input.text.clone(),
            test_command: input.command,
            documents: BTreeMap::from([("intake.md".into(), input.text)]),
            error: None,
            scope: Vec::new(),
            rebind: false,
        };
        Self {
            plugin,
            digest: code.digest.clone(),
            directory: code.run_directory.clone(),
            detail,
            spec_revision: None,
            design_revision: None,
            feedback: vec![],
            tasks: vec![],
            original: BTreeMap::new(),
            expected: BTreeMap::new(),
            pending: BTreeMap::new(),
            result_path: None,
            test_passed: false,
            test_started: None,
            workspace: input.workspace,
        }
    }

    pub(super) fn root(&self) -> PathBuf {
        self.workspace.clone()
    }

    pub(super) fn reset(&mut self, code: &AppCode) {
        self.digest.clone_from(&code.digest);
        self.spec_revision = None;
        self.design_revision = None;
        self.tasks.clear();
        self.detail.scope.clear();
        self.original.clear();
        self.expected.clear();
        self.pending.clear();
        self.test_passed = false;
        self.test_started = None;
        self.result_path = None;
        let s = &mut self.detail.summary;
        s.task_index = 0;
        s.task_count = 0;
        s.fixes = 0;
        s.max_fixes = code.max_fixes;
        let mut history = BTreeMap::new();
        for (path, text) in std::mem::take(&mut self.detail.documents) {
            let keep = path.starts_with("history/")
                || path.starts_with("decisions/")
                || path == "intake.md";
            let key = if keep {
                path
            } else {
                format!("history/{}/{path}", s.revision)
            };
            history.insert(key, text);
        }
        self.detail.documents = history;
        self.go("spec", "running");
    }

    pub(super) fn go(&mut self, stage: &str, status: &str) {
        self.detail.summary.stage = stage.into();
        self.detail.summary.status = status.into();
    }

    pub(super) fn block(&mut self, message: &str) {
        self.detail.summary.status = "blocked".into();
        self.detail.error = Some(ark_common::truncate_utf8(message, 1024).to_string());
    }

    pub(super) fn doc(&mut self, name: &str, content: String) {
        let docs = &mut self.detail.documents;
        if let Some(old) = docs.insert(name.into(), content) {
            let rev = self.detail.summary.revision;
            docs.insert(format!("history/{rev}/{name}"), old);
        }
    }

    pub(super) fn mirror_path(&self, name: &str) -> Result<PathBuf> {
        files::location(
            &self.workspace,
            &format!("{}/{}/{}", self.directory, self.detail.summary.ticket, name),
        )
    }

    pub(super) fn export_marker(&self, home: &Path) -> PathBuf {
        home.join(format!("{}.publishing", self.detail.summary.id))
    }

    pub(super) fn reconcile_export(&self, home: &Path) -> Result<()> {
        let marker = self.export_marker(home);
        if !marker.try_exists()? {
            return Ok(());
        }
        let last: u32 = serde_json::from_slice(&std::fs::read(&marker)?)?;
        if last.checked_add(1) != Some(self.detail.summary.revision) {
            return Ok(());
        }
        // A known prior version can be replaced; independently edited input cannot.
        for name in [
            "intake.md",
            "spec.md",
            "context.md",
            "design.md",
            "tasks.json",
        ] {
            let Some(target) = self.detail.documents.get(name) else {
                continue;
            };
            let path = self.mirror_path(name)?;
            if !path.try_exists()? {
                continue;
            }
            let previous = self.detail.documents.get(&format!("history/{last}/{name}"));
            if path.metadata()?.len() > 256 * 1024 {
                return Err(ArkError::conflict("oversized input"));
            }
            let current = std::fs::read_to_string(&path)?;
            if &current != target && previous != Some(&current) {
                return Err(ArkError::conflict(format!("input changed: {name}")));
            }
        }
        self.export()?;
        std::fs::remove_file(marker)?;
        Ok(())
    }

    pub(super) fn check_inputs(&self) -> Result<()> {
        for name in [
            "intake.md",
            "spec.md",
            "context.md",
            "design.md",
            "tasks.json",
        ] {
            if let Some(expected) = self.detail.documents.get(name) {
                let path = self.mirror_path(name)?;
                // Recover a missing mirror after an interrupted atomic export.
                // Existing, edited input is never taken as a new approval.
                if !path.try_exists()? {
                    ark_common::write_text_atomic(&path, expected)?;
                }
                if path.metadata()?.len() != expected.len() as u64
                    || std::fs::read_to_string(path)? != *expected
                {
                    return Err(ArkError::conflict(format!("input changed: {name}")));
                }
            }
        }
        Ok(())
    }

    pub(super) fn export(&self) -> Result<()> {
        for (name, text) in &self.detail.documents {
            let target = self.mirror_path(name)?;
            if target.try_exists()?
                && target.metadata()?.len() == text.len() as u64
                && std::fs::read(&target)? == text.as_bytes()
            {
                continue;
            }
            ark_common::write_text_atomic(&target, text)?;
        }
        self.export_status()
    }

    pub(super) fn check_previous_inputs(&self, home: &Path) -> Result<()> {
        Self::read(home, self.detail.summary.id)?.check_inputs()
    }

    pub(super) fn export_status(&self) -> Result<()> {
        let s = &self.detail.summary;
        let snapshot = serde_json::json!({
            "ticket":s.ticket,"id":s.id,"status":s.status,"stage":s.stage,"revision":s.revision,
            "threadId":self.detail.thread_id,"resultProtocol":"result-json-v1",
            "approvals":{"spec":self.spec_revision.is_some(),"design":self.design_revision.is_some()},
            "approvedRevisions":{"spec":self.spec_revision,"design":self.design_revision},
            "taskIndex":s.task_index,"taskCount":s.task_count,"fixAttempts":s.fixes,
            "maxFixAttempts":s.max_fixes,"updatedAt":s.updated_at,"error":self.detail.error,
            "allowedPaths":self.detail.scope,"package":self.digest
        });
        ark_common::write_json_file(&self.mirror_path("state.json")?, &snapshot)
    }

    pub(super) fn read(home: &Path, id: RunId) -> Result<Self> {
        let file = home.join(format!("{id}.json"));
        if !file.is_file() || file.metadata()?.len() > 12 * 1024 * 1024 {
            return Err(ArkError::not_found("unknown or oversized run"));
        }
        let run: Self = serde_json::from_slice(&std::fs::read(file)?)?;
        if run.detail.summary.id != id {
            return Err(ArkError::conflict("run id mismatch"));
        }
        Ok(run)
    }

    pub(super) fn persist(&mut self, home: &Path) -> Result<()> {
        let s = &mut self.detail.summary;
        s.updated_at = chrono::Utc::now().to_rfc3339();
        s.revision = s
            .revision
            .checked_add(1)
            .ok_or_else(|| ArkError::conflict("revision overflow"))?;
        let path = home.join(format!("{}.json", s.id));
        let data = serde_json::to_string(&self)?;
        if data.len() > 12 * 1024 * 1024 {
            return Err(ArkError::conflict("run storage budget reached"));
        }
        ark_common::write_text_atomic(&path, &data)
    }
}
