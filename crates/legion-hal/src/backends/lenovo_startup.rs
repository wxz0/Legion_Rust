//! Reversible pause of identified Lenovo boot and logon entries.
mod registry;
mod services;
mod shortcuts;

use super::{app_data, autostart, conflicts, interactive_user};
use legion_common::{HalError, LenovoStartupItem};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{VARIANT_FALSE, VARIANT_TRUE},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            TaskScheduler::*,
            Variant::VARIANT,
        },
    },
    core::{BSTR, Interface},
};

// Exact task IDs, even if other tasks share the vendor folder or executable.
// LenovoNowTask has a logon trigger plus vendor event/time triggers; disable the whole task.
const TASKS: &[(&str, &str, &str)] = &[(
    r"\Lenovo",
    "LenovoNowTask",
    r"Lenovo\LenovoNow\x86\LenovoNow.Task.exe",
)];
const MAX_ENTRIES: usize = 32;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
enum Id {
    Run {
        scope: registry::Scope,
        name: String,
    },
    Task {
        folder: String,
        name: String,
    },
    Service {
        name: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
enum State {
    Run(Option<Vec<u8>>),
    Task(bool),
    Service(services::StartType),
}

impl State {
    fn enabled(&self) -> Option<bool> {
        match self {
            Self::Run(None) | Self::Task(true) => Some(true),
            Self::Task(false) => Some(false),
            Self::Run(Some(value)) => registry::approved(value),
            Self::Service(start) => Some(*start != services::StartType::Disabled),
        }
    }
}

struct Entry {
    id: Id,
    signature: String,
    exe: PathBuf,
    state: State,
    task: Option<IRegisteredTask>,
}

impl Id {
    fn label(&self) -> String {
        match self {
            Self::Run { name, .. } => format!("{name}（启动项）"),
            Self::Task { name, .. } => format!("{name}（计划任务）"),
            Self::Service { name } => format!("{name}（Windows 服务）"),
        }
    }
}

impl Entry {
    fn replace(&self, sid: &str, from: &State, to: &State) -> Result<(), HalError> {
        match (&self.id, &self.task, from, to) {
            (Id::Run { scope, name }, None, State::Run(from), State::Run(to)) => {
                registry::replace_run(sid, *scope, name, &self.signature, from, to)
            }
            (Id::Service { name }, None, State::Service(from), State::Service(to)) => {
                services::replace(name, &self.signature, *from, *to)
            }
            (Id::Task { .. }, Some(task), State::Task(from), State::Task(to)) => {
                if task_signature(task)? != self.signature || task_enabled(task)? != *from {
                    return Err(HalError::Conflict);
                }
                unsafe {
                    task.SetEnabled(if *to { VARIANT_TRUE } else { VARIANT_FALSE })
                        .map_err(autostart::map)?;
                }
                if task_enabled(task)? != *to {
                    return Err(HalError::Conflict);
                }
                Ok(())
            }
            _ => Err(HalError::Conflict),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Record {
    id: Id,
    signature: String,
    before: State,
    paused: State,
}

impl Record {
    fn capture(entry: &Entry, paused: State) -> Self {
        Self {
            id: entry.id.clone(),
            signature: entry.signature.clone(),
            before: entry.state.clone(),
            paused,
        }
    }
    fn matches(&self, entry: &Entry) -> bool {
        self.id == entry.id
            && self.signature == entry.signature
            && self.before.enabled() == Some(true)
            && self.paused.enabled() == Some(false)
    }
}

pub fn status() -> Result<Vec<LenovoStartupItem>, HalError> {
    let sid = interactive_user::sid().map_err(backend)?;
    let _guard = conflicts::lock_journal()?;
    let _apartment = Apartment::open()?;
    let journal = load_journal(&sid)?;
    let entries = discover(&sid)?;
    let mut rows: Vec<_> = entries
        .iter()
        .map(|entry| LenovoStartupItem {
            label: entry.id.label(),
            enabled: entry.state.enabled() == Some(true),
            paused_by_us: journal
                .iter()
                .any(|record| record.matches(entry) && record.paused == entry.state),
        })
        .collect();
    for record in &journal {
        if !entries.iter().any(|entry| {
            record.matches(entry) && (entry.state == record.before || entry.state == record.paused)
        }) {
            rows.push(LenovoStartupItem {
                label: format!("{}（原项目已变更）", record.id.label()),
                enabled: false,
                paused_by_us: false,
            });
        }
    }
    Ok(rows)
}

pub fn has_pending_recovery() -> Result<bool, HalError> {
    let sid = interactive_user::sid().map_err(backend)?;
    let _guard = conflicts::lock_journal()?;
    Ok(!load_journal(&sid)?.is_empty())
}

pub fn manage(pause: bool) -> Result<(), HalError> {
    let sid = interactive_user::sid().map_err(backend)?;
    let _guard = conflicts::lock_journal()?;
    let _apartment = Apartment::open()?;
    let mut journal = load_journal(&sid)?;
    let entries = discover(&sid)?;
    if !pause {
        return restore(&sid, &entries, &mut journal);
    }
    let mut targets = Vec::new();
    for entry in &entries {
        if let Some(record) = journal.iter().find(|record| record.id == entry.id) {
            if !record.matches(entry) {
                return Err(HalError::Conflict);
            }
            if record.paused == entry.state {
                targets.push(entry);
                continue;
            }
            if record.before != entry.state {
                return Err(HalError::Conflict);
            }
            // Retry an interrupted pause; the original state is still on disk.
            entry.replace(&sid, &record.before, &record.paused)?;
        } else {
            if entry.state.enabled() != Some(true) {
                continue;
            }
            let paused = match &entry.state {
                State::Run(_) => State::Run(Some(registry::disabled_value())),
                State::Task(_) => State::Task(false),
                State::Service(_) => State::Service(services::StartType::Disabled),
            };
            if journal
                .iter()
                .filter(|record| record.id.journal_key(&sid) == entry.id.journal_key(&sid))
                .count()
                >= MAX_ENTRIES
            {
                return Err(HalError::Conflict);
            }
            journal.push(Record::capture(entry, paused.clone()));
            // Store the exact before/after states *before* touching Windows. An interrupted
            // operation is distinguishable from a successfully disabled entry on restart.
            save_journal(&sid, &entry.id, &journal)?;
            entry.replace(&sid, &entry.state, &paused)?;
        }
        targets.push(entry);
    }
    // Disable all matched launch paths before stopping their running instances.
    let mut paths = targets
        .iter()
        .filter(|entry| !matches!(&entry.id, Id::Service { .. }))
        .map(|entry| normalized(&entry.exe))
        .collect::<BTreeSet<_>>();
    for entry in &targets {
        // The matched login task launches Lenovo Now's companion executable. Never add
        // the updater or another vendor program solely because it shares a directory.
        if matches!(&entry.id, Id::Task { name, .. } if name == "LenovoNowTask") {
            let path = entry.exe.with_file_name("LenovoNow.exe");
            if path.is_file() && path.canonicalize().ok().as_deref() == Some(path.as_path()) {
                paths.insert(normalized(&path));
            }
        }
    }
    let mut failures = Vec::new();
    for entry in targets {
        if let Id::Service { name } = &entry.id
            && let Err(error) = services::stop(name, &entry.signature)
        {
            failures.push(format!("{}: {error}", entry.id.label()));
        }
        if let Some(task) = &entry.task {
            let result = if task_signature(task)? == entry.signature && !task_enabled(task)? {
                unsafe { stop_task(task) }.map_err(autostart::map)
            } else {
                Err(HalError::Conflict)
            };
            if let Err(error) = result {
                failures.push(format!("{}: {error}", entry.id.label()));
            }
        }
    }
    if let Err(error) = super::processes::stop_matching(&paths, &sid) {
        failures.push(error.to_string());
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(HalError::Backend(failures.join("; ")))
    }
}

unsafe fn stop_task(task: &IRegisteredTask) -> windows::core::Result<()> {
    if unsafe { task.GetInstances(0)?.Count()? } > 0 {
        unsafe {
            task.Stop(0)?;
        }
    }
    Ok(())
}

fn restore(sid: &str, entries: &[Entry], journal: &mut Vec<Record>) -> Result<(), HalError> {
    let mut unmatched = false;
    let mut index = 0;
    while index < journal.len() {
        let record = &journal[index];
        if let Some(entry) = entries.iter().find(|entry| record.matches(entry)) {
            if entry.state == record.paused {
                entry.replace(sid, &record.paused, &record.before)?;
            } else if entry.state != record.before {
                index += 1;
                unmatched = true;
                continue;
            }
            let restored = journal.remove(index);
            save_journal(sid, &restored.id, journal)?;
        } else {
            index += 1;
            unmatched = true;
        }
    }
    if unmatched {
        Err(HalError::Conflict)
    } else {
        Ok(())
    }
}

impl Id {
    fn journal_key<'a>(&self, sid: &'a str) -> &'a str {
        match self {
            Self::Service { .. } => services::JOURNAL_KEY,
            _ => sid,
        }
    }
}

fn load_journal(sid: &str) -> Result<Vec<Record>, HalError> {
    let mut records = Vec::new();
    for key in [sid, services::JOURNAL_KEY] {
        let stored = registry::load(key)?;
        if stored
            .iter()
            .any(|record| record.id.journal_key(sid) != key)
        {
            return Err(HalError::Conflict);
        }
        records.extend(stored);
    }
    Ok(records)
}

fn save_journal(sid: &str, id: &Id, journal: &[Record]) -> Result<(), HalError> {
    let key = id.journal_key(sid);
    registry::save(
        key,
        journal
            .iter()
            .filter(|record| record.id.journal_key(sid) == key),
    )
}

fn discover(sid: &str) -> Result<Vec<Entry>, HalError> {
    let roots = app_data::program_files().map_err(backend)?;
    let mut result = registry::discover(sid, &roots)?;
    result.extend(shortcuts::discover(sid, &roots)?);
    let service: ITaskService = unsafe {
        CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).map_err(autostart::map)?
    };
    let empty = VARIANT::default();
    unsafe {
        service
            .Connect(&empty, &empty, &empty, &empty)
            .map_err(autostart::map)?;
    }
    for &(folder, name, relative) in TASKS {
        let Some(dir) = autostart::optional(unsafe { service.GetFolder(&BSTR::from(folder)) })?
        else {
            continue;
        };
        let Some(task) = autostart::optional(unsafe { dir.GetTask(&BSTR::from(name)) })? else {
            continue;
        };
        if let Some(exe) = task_exe(&task, &roots, relative)? {
            result.push(Entry {
                id: Id::Task {
                    folder: folder.into(),
                    name: name.into(),
                },
                signature: task_signature(&task)?,
                exe,
                state: State::Task(task_enabled(&task)?),
                task: Some(task),
            });
        }
    }
    if result.len() > MAX_ENTRIES {
        return Err(HalError::Conflict);
    }
    result.extend(services::discover(&roots)?);
    Ok(result)
}

fn task_exe(
    task: &IRegisteredTask,
    roots: &[PathBuf; 2],
    relative: &str,
) -> Result<Option<PathBuf>, HalError> {
    let map = autostart::map;
    unsafe {
        let definition = task.Definition().map_err(map)?;
        let triggers = definition.Triggers().map_err(map)?;
        let mut logon = false;
        let mut trigger_count = 0;
        triggers.Count(&mut trigger_count).map_err(map)?;
        for index in 1..=trigger_count {
            let trigger = triggers.get_Item(index).map_err(map)?;
            let mut kind = TASK_TRIGGER_TYPE2::default();
            trigger.Type(&mut kind).map_err(map)?;
            logon |= matches!(kind, TASK_TRIGGER_LOGON | TASK_TRIGGER_BOOT);
        }
        if !logon {
            return Ok(None);
        }
        let actions = definition.Actions().map_err(map)?;
        let mut count = 0;
        actions.Count(&mut count).map_err(map)?;
        if count != 1 {
            return Ok(None);
        }
        let Ok(action) = actions.get_Item(1).map_err(map)?.cast::<IExecAction>() else {
            return Ok(None);
        };
        let mut path = BSTR::new();
        action.Path(&mut path).map_err(map)?;
        let path = path.to_string();
        let path = Path::new(path.trim_matches('"'));
        Ok(roots
            .iter()
            .find_map(|root| exact_binary(path, &root.join(relative))))
    }
}

fn task_enabled(task: &IRegisteredTask) -> Result<bool, HalError> {
    unsafe {
        task.Enabled()
            .map(|value| value != VARIANT_FALSE)
            .map_err(autostart::map)
    }
}
fn task_signature(task: &IRegisteredTask) -> Result<String, HalError> {
    // Normalize only the enabled setting of this detached definition. No other field changes.
    unsafe {
        let map = autostart::map;
        let definition = task.Definition().map_err(map)?;
        definition
            .Settings()
            .map_err(map)?
            .SetEnabled(VARIANT_TRUE)
            .map_err(map)?;
        let mut xml = BSTR::new();
        definition.XmlText(&mut xml).map_err(map)?;
        Ok(xml.to_string())
    }
}

fn normalized(path: &Path) -> String {
    path.as_os_str().to_string_lossy().to_ascii_lowercase()
}

fn exact_binary(path: &Path, expected: &Path) -> Option<PathBuf> {
    if normalized(path) != normalized(expected) {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    // Do not follow junctions/reparse redirections to a different vendor, drive or user directory.
    if normalized(&canonical) != format!(r"\\?\{}", normalized(expected)) || !canonical.is_file() {
        return None;
    }
    Some(canonical)
}

fn backend(error: io::Error) -> HalError {
    HalError::Backend(error.to_string())
}

struct Apartment;
impl Apartment {
    fn open() -> Result<Self, HalError> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(autostart::map)?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_survives_serialization_and_rejects_replaced_entries() {
        let mut entry = Entry {
            id: Id::Run {
                scope: registry::Scope::User,
                name: "Lenovo Now".into(),
            },
            signature: "original command".into(),
            exe: PathBuf::new(),
            state: State::Run(None),
            task: None,
        };
        let record = Record::capture(&entry, State::Run(Some(registry::disabled_value())));
        let stored = serde_json::to_vec(&record).unwrap();
        let record: Record = serde_json::from_slice(&stored).unwrap();
        assert_eq!(record.before, State::Run(None));
        assert!(record.matches(&entry));
        entry.signature = "new command under the same display name".into();
        assert!(!record.matches(&entry));
    }

    #[test]
    fn service_recovery_preserves_original_start_type_for_all_users() {
        use services::StartType;

        for original in [StartType::Automatic, StartType::Manual] {
            let mut entry = Entry {
                id: Id::Service {
                    name: "LZService".into(),
                },
                signature: "original SCM executable".into(),
                exe: PathBuf::new(),
                state: State::Service(original),
                task: None,
            };
            let record = Record::capture(&entry, State::Service(StartType::Disabled));
            let stored = serde_json::to_vec(&record).unwrap();
            let record: Record = serde_json::from_slice(&stored).unwrap();
            assert_eq!(record.before, State::Service(original));
            assert_eq!(record.id.journal_key("user-1"), services::JOURNAL_KEY);
            assert_eq!(record.id.journal_key("user-2"), services::JOURNAL_KEY);
            entry.state = State::Service(StartType::Disabled);
            assert!(record.matches(&entry) && entry.state == record.paused);
            entry.signature = "changed SCM executable".into();
            assert!(!record.matches(&entry));
        }
    }
}
