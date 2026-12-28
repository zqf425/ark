//! Both tool sets share this one dynamic group. Each producer can replace
//! only its own contribution. No reconnection or tool invocation under the lock.

use super::*;

pub(super) struct DynamicGroup {
    pub(super) protected: BTreeSet<String>,
    pub(super) state: RwLock<State>,
}

fn owner(source: ToolSource<'_>) -> String {
    match source {
        ToolSource::Plugin(id) => format!("plugin/{id}"),
        ToolSource::Server(id) => format!("server/{id}"),
    }
}

impl ToolPublisher for DynamicGroup {
    fn publish(&self, source: ToolSource<'_>, tools: Vec<Arc<dyn Tool>>) -> Result<()> {
        let group = owner(source);
        let (ToolSource::Plugin(id) | ToolSource::Server(id)) = source;
        let prefix = format!("{id}.");
        let incoming = prepare_group(&group, tools)?;
        if incoming
            .keys()
            .any(|name| self.protected.contains(name) || !name.starts_with(&prefix))
        {
            return Err(ArkError::conflict(format!(
                "invalid tool namespace for {group}"
            )));
        }
        self.state
            .write()
            .map_err(|_| ArkError::internal("dynamic tool registry poisoned"))?
            .replace(&group, incoming)
    }

    fn withdraw(&self, source: ToolSource<'_>) {
        let group = owner(source);
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = state.entries.len();
        state
            .entries
            .retain(|_, entry| entry.group.as_deref() != Some(&group));
        if state.entries.len() != before {
            state.version += 1;
        }
    }
}

pub(super) fn prepare_group(
    group: &str,
    tools: Vec<Arc<dyn Tool>>,
) -> Result<BTreeMap<String, Entry>> {
    let group = group.trim();
    if group.is_empty() {
        return Err(ArkError::validation("tool group must not be empty"));
    }
    let mut incoming = BTreeMap::new();
    for tool in tools {
        let name = tool.name().to_owned();
        if incoming
            .insert(name.clone(), Entry::new(tool, Some(group.to_owned())))
            .is_some()
        {
            return Err(ArkError::conflict(format!(
                "tool `{name}` is registered more than once by group `{group}`"
            )));
        }
    }
    Ok(incoming)
}

impl State {
    pub(super) fn replace(&mut self, group: &str, incoming: BTreeMap<String, Entry>) -> Result<()> {
        for name in incoming.keys() {
            if self
                .entries
                .get(name)
                .is_some_and(|entry| entry.group.as_deref() != Some(group))
            {
                return Err(ArkError::conflict(format!(
                    "tool `{name}` is already registered"
                )));
            }
        }
        let changed = group_changed(&self.entries, group, &incoming);
        self.entries
            .retain(|_, entry| entry.group.as_deref() != Some(group));
        self.entries.extend(incoming);
        if changed {
            self.version += 1;
        }
        Ok(())
    }
}

fn group_changed(
    entries: &BTreeMap<String, Entry>,
    group: &str,
    incoming: &BTreeMap<String, Entry>,
) -> bool {
    let existing: BTreeMap<&str, u64> = entries
        .iter()
        .filter_map(|(name, entry)| {
            (entry.group.as_deref() == Some(group)).then_some((name.as_str(), entry.fingerprint))
        })
        .collect();
    let replacement: BTreeMap<&str, u64> = incoming
        .iter()
        .map(|(name, entry)| (name.as_str(), entry.fingerprint))
        .collect();
    existing != replacement
}
