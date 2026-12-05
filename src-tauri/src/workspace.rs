use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

#[path = "workspace/git.rs"]
mod git_impl;
#[path = "workspace/office.rs"]
mod office;
#[path = "workspace/paths.rs"]
pub(crate) mod paths;

pub use git_impl::GitFileDiff;
use paths::{read_text, RelativePath};

const MAX_FILE: usize = 128 * 1024;
const MAX_OUTPUT: usize = 12 * 1024;
const MAX_CHANGES: usize = 256;
const MAX_JOURNAL: usize = 8 * 1024 * 1024;
const MAX_RESULTS: usize = 100;
const MAX_SCAN_ENTRIES: usize = 3_000;
const MAX_SCAN_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Call {
    pub tool: String,
    #[serde(flatten)]
    pub args: Map<String, Value>,
}

impl Call {
    fn text(&self, key: &str) -> Result<&str, String> {
        self.optional_text(key)?
            .ok_or_else(|| format!("Укажите параметр {key}."))
    }

    fn optional_text(&self, key: &str) -> Result<Option<&str>, String> {
        self.args
            .get(key)
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| format!("Параметр {key} должен быть строкой."))
            })
            .transpose()
    }

    fn number(&self, key: &str, default: usize, max: usize) -> Result<usize, String> {
        match self.args.get(key) {
            None => Ok(default),
            Some(value) => value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| (1..=max).contains(&n))
                .ok_or_else(|| format!("Параметр {key} должен быть целым числом от 1 до {max}.")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Entry {
    File(String),
    Office(String),
    Directory,
}

impl Entry {
    fn bytes(&self) -> usize {
        match self {
            Self::File(text) | Self::Office(text) => text.len(),
            Self::Directory => 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Change {
    pub path: String,
    before: Option<Entry>,
    after: Option<Entry>,
}

impl Change {
    pub fn produced_file(&self) -> bool {
        matches!(self.after, Some(Entry::File(_) | Entry::Office(_)))
    }

    fn bytes(&self) -> usize {
        self.path.len()
            + self.before.as_ref().map_or(0, Entry::bytes)
            + self.after.as_ref().map_or(0, Entry::bytes)
    }
}

pub struct Workspace {
    inner: paths::Root,
    changes: Vec<Change>,
}

pub struct Artifact {
    resolved: paths::Resolved,
    file: fs::File,
}

impl Artifact {
    pub fn path(&self) -> &Path {
        &self.resolved.path
    }

    pub fn save_copy(&mut self, destination: &Path) -> Result<(), String> {
        let parent = destination.parent().ok_or("Выберите папку для сохранения")?;
        let mut output = tempfile::NamedTempFile::new_in(parent).map_err(safe_io)?;
        io::copy(&mut self.file, &mut output).map_err(safe_io)?;
        output.as_file().sync_all().map_err(safe_io)?;
        output.persist_noclobber(destination).map_err(|error| safe_io(error.error))?;
        Ok(())
    }
}

type Checkpoint<'a> = dyn FnMut(&[Change]) -> Result<(), String> + Send + 'a;

impl Workspace {
    pub fn new(root: &str) -> Result<Self, String> {
        Ok(Self {
            inner: paths::Root::new(root)?,
            changes: Vec::new(),
        })
    }

    pub fn changes(&self) -> Vec<Change> {
        self.changes.clone()
    }

    pub fn open_artifact(&self, relative: &str) -> Result<Artifact, String> {
        let resolved = self.inner.resolve(relative, false)?;
        let file = paths::open_regular_file(&resolved.path, MAX_JOURNAL)?;
        #[cfg(windows)]
        paths::verify_open_path(&file, &resolved.path)?;
        Ok(Artifact { resolved, file })
    }

    pub async fn execute(
        &mut self,
        call: &Call,
        write: bool,
        checkpoint: &mut Checkpoint<'_>,
    ) -> Result<String, String> {
        self.execute_cancellable(call, write, checkpoint, &Default::default()).await
    }

    pub(crate) async fn execute_cancellable(
        &mut self,
        call: &Call,
        write: bool,
        checkpoint: &mut Checkpoint<'_>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<String, String> {
        match call.tool.as_str() {
            "list" => self.scan(call, Scan::List),
            "find" => self.scan(call, Scan::Find),
            "search" => self.scan(call, Scan::Search),
            "read" => self.read(call),
            "skill" => self.skill(call),
            "git" => git_impl::inspect(&self.inner, call.text("action")?).await,
            "write" | "replace" | "move" | "trash" | "mkdir" | "office" if !write => {
                Err("Этот режим разрешает только чтение рабочей папки.".into())
            }
            "write" => self.write(call, false, checkpoint),
            "office" => self.office(call, checkpoint, cancel).await,
            "replace" => self.write(call, true, checkpoint),
            "move" => self.move_file(call, checkpoint),
            "trash" => self.trash(call, checkpoint),
            "mkdir" => self.mkdir(call, checkpoint),
            _ => Err("Неизвестный файловый инструмент.".into()),
        }
    }

    fn read(&self, call: &Call) -> Result<String, String> {
        let start = call.number("start_line", 1, MAX_FILE)?;
        let count = call.number("line_count", 200, 400)?;
        let path = self.inner.resolve(call.text("path")?, false)?;
        let text = read_text(&path.path)?;
        let mut output = String::new();
        for (index, line) in text.lines().enumerate().skip(start - 1).take(count) {
            if !push_line(&mut output, &format!("{} | {line}", index + 1)) {
                break;
            }
        }
        Ok(output)
    }

    pub(crate) const SKILL_DIRECTORIES: &[&str] =
        &[".agents/skills", ".codex/skills", ".giga/skills"];

    fn valid_skill_name(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }

    pub(crate) fn skill_names(&self) -> Result<std::collections::BTreeSet<String>, String> {
        let mut skills = std::collections::BTreeSet::new();
        for directory in Self::SKILL_DIRECTORIES {
            let Ok(parent) = self.inner.resolve(directory, false) else {
                continue;
            };
            if parent.kind()? != Some(paths::Kind::Directory) {
                continue;
            }
            for entry in fs::read_dir(&parent.path).map_err(safe_io)?.take(100) {
                let name = entry.map_err(safe_io)?.file_name();
                let Some(name) = name.to_str().filter(|name| Self::valid_skill_name(name)) else {
                    continue;
                };
                let path = format!("{directory}/{name}/SKILL.md");
                if let Ok(file) = self.inner.resolve(&path, false) {
                    if file.kind().ok().flatten() == Some(paths::Kind::File) {
                        skills.insert(name.to_owned());
                    }
                }
            }
        }
        Ok(skills)
    }

    pub(crate) fn read_skill(&self, name: &str) -> Result<String, String> {
        if !Self::valid_skill_name(name) {
            return Err("Недопустимое имя Skill.".into());
        }
        for directory in Self::SKILL_DIRECTORIES {
            let path = format!("{directory}/{name}/SKILL.md");
            if let Ok(file) = self.inner.resolve(&path, false) {
                if file.kind()? == Some(paths::Kind::File) {
                    let text = read_text(&file.path)?;
                    let end = text.floor_char_boundary(text.len().min(MAX_OUTPUT));
                    let mut result = text[..end].to_owned();
                    if end < text.len() {
                        result
                            .push_str("\n[Вывод сокращён. Используйте read для следующих строк.]");
                    }
                    return Ok(format!("{path}\n{result}"));
                }
            }
        }
        Err("Skill с этим именем отсутствует в рабочей папке.".into())
    }

    pub(crate) fn skill_file(&self, relative: &str) -> Result<std::fs::File, String> {
        let file = self.inner.resolve(relative, false)?;
        let opened = paths::open_text_file(&file.path)?;
        #[cfg(windows)]
        paths::verify_open_path(&opened, &file.path)?;
        Ok(opened)
    }

    pub fn skill(&self, call: &Call) -> Result<String, String> {
        match call.text("action")? {
            "list" => {
                serde_json::to_string(&self.skill_names()?).map_err(|error| error.to_string())
            }
            "read" => self.read_skill(call.text("name")?),
            _ => Err("Доступные операции Skill: list и read.".into()),
        }
    }

    fn scan(&self, call: &Call, scan: Scan) -> Result<String, String> {
        let path = self
            .inner
            .resolve(call.optional_text("path")?.unwrap_or("."), true)?;
        if path.kind()? != Some(paths::Kind::Directory) {
            return Err("Для поиска или просмотра укажите существующую папку.".into());
        }
        let query = if matches!(scan, Scan::List) {
            ""
        } else {
            let query = call.text("query")?;
            if query.is_empty() || query.len() > 256 || query.contains(['\r', '\n', '\0']) {
                return Err(
                    "Поисковый запрос должен содержать от 1 до 256 байт в одной строке.".into(),
                );
            }
            query
        };
        let mut walker = ignore::WalkBuilder::new(self.inner.path());
        walker
            .hidden(false)
            .parents(false)
            .git_global(false)
            .git_exclude(false)
            .require_git(false)
            .follow_links(false);
        walker.max_depth(Some(if matches!(scan, Scan::List) {
            path.relative.depth() + 1
        } else {
            paths::MAX_DEPTH
        }));
        let base = path.path.clone();
        let root = self.inner.path().to_path_buf();
        walker.filter_entry(move |item| {
            let item_path = item.path();
            if item.depth() == 0 {
                return true;
            }
            if !item_path.starts_with(&base) && !base.starts_with(item_path) {
                return false;
            }
            let relative = item_path
                .strip_prefix(&root)
                .expect("walker starts at workspace root");
            RelativePath::parse(&relative.to_string_lossy(), false).is_ok()
                && fs::symlink_metadata(item_path)
                    .is_ok_and(|metadata| !paths::is_reparse(&metadata))
        });

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut result = String::new();
        let mut hits = 0;
        let mut scanned_bytes = 0;
        for (index, item) in walker.build().enumerate() {
            if index >= MAX_SCAN_ENTRIES || hits >= MAX_RESULTS || Instant::now() >= deadline {
                push_line(&mut result, "[Достигнут лимит поиска]");
                break;
            }
            let Ok(item) = item else { continue };
            if !item.path().starts_with(&path.path) || item.path() == path.path {
                continue;
            }
            let Ok(relative) = item.path().strip_prefix(self.inner.path()) else {
                continue;
            };
            let name = relative.to_string_lossy().replace('\\', "/");
            if matches!(scan, Scan::List) || matches!(scan, Scan::Find) && name.contains(query) {
                let display = if item.file_type().is_some_and(|kind| kind.is_dir()) {
                    format!("{name}/")
                } else {
                    name
                };
                if !push_line(&mut result, &display) {
                    break;
                }
                hits += 1;
            } else if matches!(scan, Scan::Search)
                && item.file_type().is_some_and(|kind| kind.is_file())
            {
                let Ok(guarded) = self.inner.resolve(&name, false) else {
                    continue;
                };
                let Ok(text) = read_text(&guarded.path) else {
                    continue;
                };
                scanned_bytes += text.len();
                if scanned_bytes > MAX_SCAN_BYTES {
                    push_line(&mut result, "[Достигнут лимит чтения]");
                    break;
                }
                for (line_number, line) in text.lines().enumerate() {
                    if line.contains(query) {
                        if !push_line(&mut result, &format!("{name}:{}: {line}", line_number + 1)) {
                            return Ok(result);
                        }
                        hits += 1;
                        if hits >= MAX_RESULTS {
                            break;
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    fn write(
        &mut self,
        call: &Call,
        replace: bool,
        checkpoint: &mut Checkpoint<'_>,
    ) -> Result<String, String> {
        let path = self.inner.resolve(call.text("path")?, false)?;
        if office::binary_extension(&path.path).is_some() {
            return Err("Для DOCX, XLSX, PPTX и PDF используйте инструмент Office.".into());
        }
        let before = snapshot(&path.path)?;
        let next = if replace {
            let Some(Entry::File(existing)) = &before else {
                return Err("Файл для правки не найден.".into());
            };
            let old = call.text("old")?;
            if old.is_empty() || existing.match_indices(old).take(2).count() != 1 {
                return Err("Заменяемый фрагмент должен встречаться ровно один раз.".into());
            }
            existing.replacen(old, call.text("new")?, 1)
        } else {
            call.text("text")?.to_owned()
        };
        paths::validate_text(&next)?;
        let change = Change {
            path: path.relative.name().into(),
            before,
            after: Some(Entry::File(next)),
        };
        self.check_budget(std::slice::from_ref(&change))?;
        checkpoint(std::slice::from_ref(&change))?;
        apply(&path.path, &change.before, &change.after)?;
        let message = format!("Сохранён файл {}", change.path);
        self.changes.push(change);
        Ok(message)
    }

    fn move_file(
        &mut self,
        call: &Call,
        checkpoint: &mut Checkpoint<'_>,
    ) -> Result<String, String> {
        let from = self.inner.resolve(call.text("from")?, false)?;
        let to = self.inner.resolve(call.text("to")?, false)?;
        let entry = snapshot(&from.path)?;
        if !matches!(entry, Some(Entry::File(_))) {
            return Err("Перемещение поддерживает обычные текстовые файлы.".into());
        }
        if to.kind()?.is_some() {
            return Err("Файл или папка назначения уже существует.".into());
        }
        let pair = [
            Change {
                path: from.relative.name().into(),
                before: entry.clone(),
                after: None,
            },
            Change {
                path: to.relative.name().into(),
                before: None,
                after: entry,
            },
        ];
        self.check_budget(&pair)?;
        checkpoint(&pair)?;
        if snapshot(&from.path)? != pair[0].before {
            return Err("Исходный файл изменился во время операции.".into());
        }
        paths::move_new(&from.path, &to.path).map_err(safe_io)?;
        let message = format!("{} → {}", pair[0].path, pair[1].path);
        self.changes.extend(pair);
        Ok(message)
    }

    fn trash(&mut self, call: &Call, checkpoint: &mut Checkpoint<'_>) -> Result<String, String> {
        let path = self.inner.resolve(call.text("path")?, false)?;
        let before = snapshot(&path.path)?;
        if !matches!(before, Some(Entry::File(_))) {
            return Err("Удаление с восстановлением поддерживает обычные текстовые файлы.".into());
        }
        let change = Change {
            path: path.relative.name().into(),
            before,
            after: None,
        };
        self.check_budget(std::slice::from_ref(&change))?;
        checkpoint(std::slice::from_ref(&change))?;
        apply(&path.path, &change.before, &change.after)?;
        let message = format!(
            "Удалён файл {}. Содержимое сохранено в журнале задачи",
            change.path
        );
        self.changes.push(change);
        Ok(message)
    }

    fn mkdir(&mut self, call: &Call, checkpoint: &mut Checkpoint<'_>) -> Result<String, String> {
        let path = self.inner.resolve(call.text("path")?, false)?;
        let change = Change {
            path: path.relative.name().into(),
            before: None,
            after: Some(Entry::Directory),
        };
        self.check_budget(std::slice::from_ref(&change))?;
        checkpoint(std::slice::from_ref(&change))?;
        apply(&path.path, &change.before, &change.after)?;
        let message = format!("Создана папка {}", change.path);
        self.changes.push(change);
        Ok(message)
    }

    fn check_budget(&self, next: &[Change]) -> Result<(), String> {
        let size: usize = self.changes.iter().chain(next).map(Change::bytes).sum();
        if self.changes.len() + next.len() > MAX_CHANGES || size > MAX_JOURNAL {
            return Err("Достигнут лимит журнала изменений задачи.".into());
        }
        Ok(())
    }

    pub(crate) fn recover_pending(&mut self, pending: &[Change]) -> Result<bool, String> {
        self.check_budget(pending)?;
        let mut unchanged = true;
        let mut applied = true;
        for change in pending {
            let path = self.inner.resolve(&change.path, false)?;
            let current = snapshot(&path.path)?;
            unchanged &= current == change.before;
            applied &= current == change.after;
        }
        if unchanged {
            return Ok(false);
        }
        if !applied {
            return Err("Прерванная файловая операция конфликтует с текущим состоянием проекта. Сверьте файлы перед продолжением или откатом.".into());
        }
        self.changes.extend_from_slice(pending);
        Ok(true)
    }

    pub fn restore_journal(&mut self, changes: Vec<Change>) -> Result<(), String> {
        if !self.changes.is_empty() {
            return Err("У задачи уже есть журнал изменений.".into());
        }
        self.preflight(&changes)?;
        self.changes = changes;
        Ok(())
    }

    /// Restores the undo journal for task continuation, pruning only paths that
    /// diverged on disk (e.g. via terminal commands) so resume never blocks.
    pub fn restore_journal_resilient(&mut self, changes: Vec<Change>) -> Result<bool, String> {
        if self.restore_journal(changes.clone()).is_ok() {
            return Ok(true);
        }
        let mut last: HashMap<String, &Change> = HashMap::new();
        for change in &changes {
            if let Ok(path) = RelativePath::parse(&change.path, false) {
                last.insert(path.key(), change);
            }
        }
        let mut stale_keys = HashSet::new();
        for (key, change) in &last {
            let matches_disk = self
                .inner
                .resolve(&change.path, false)
                .and_then(|resolved| snapshot(&resolved.path))
                .is_ok_and(|disk| disk == change.after);
            if !matches_disk {
                stale_keys.insert(key.clone());
            }
        }
        let filtered: Vec<Change> = changes
            .into_iter()
            .filter(|change| {
                RelativePath::parse(&change.path, false)
                    .is_ok_and(|path| !stale_keys.contains(&path.key()))
            })
            .collect();
        if filtered.is_empty() || self.preflight(&filtered).is_err() {
            self.changes.clear();
            return Ok(false);
        }
        self.changes = filtered;
        Ok(false)
    }

    fn preflight(&self, changes: &[Change]) -> Result<usize, String> {
        self.check_budget(changes)?;
        let mut last: HashMap<String, &Change> = HashMap::new();
        let mut removable = HashSet::new();
        for change in changes {
            let path = RelativePath::parse(&change.path, false)?;
            for entry in [&change.before, &change.after].into_iter().flatten() {
                match entry {
                    Entry::File(text) => paths::validate_text(text)?,
                    Entry::Office(data) => { office::decode_artifact(Path::new(path.name()), data)?; }
                    Entry::Directory => {}
                }
            }
            if change.before == Some(Entry::Directory)
                || change.after == Some(Entry::Directory) && change.before.is_some()
            {
                return Err("Журнал содержит недопустимое изменение папки.".into());
            }
            if change.before.is_none() {
                removable.insert(path.key());
            }
            if let Some(earlier) = last.insert(path.key(), change) {
                if earlier.after != change.before {
                    return Err("Журнал содержит несогласованные изменения.".into());
                }
            }
        }
        for change in last.values() {
            let path = self.inner.resolve(&change.path, false)?;
            if snapshot(&path.path)? != change.after {
                return Err(format!("{} изменён после выполнения задачи.", change.path));
            }
            if change.after == Some(Entry::Directory) {
                for child in fs::read_dir(&path.path).map_err(safe_io)? {
                    let child = child.map_err(safe_io)?;
                    let relative =
                        format!("{}/{}", change.path, child.file_name().to_string_lossy());
                    let child = RelativePath::parse(&relative, false)?;
                    if !removable.contains(&child.key()) {
                        return Err(format!("{} уже содержит сторонние изменения.", change.path));
                    }
                }
            }
        }
        Ok(last.len())
    }

    pub fn undo(root: &str, changes: &[Change]) -> Result<String, String> {
        let workspace = Self::new(root)?;
        let path_count = workspace.preflight(changes)?;
        for change in changes.iter().rev() {
            let path = workspace.inner.resolve(&change.path, false)?;
            apply(&path.path, &change.after, &change.before)?;
        }
        Ok(format!("Восстановлено путей: {path_count}"))
    }

    pub async fn git(root: &str, action: &str) -> Result<String, String> {
        let workspace = Self::new(root)?;
        git_impl::inspect(&workspace.inner, action).await
    }

    pub async fn git_branch(root: &str, name: &str) -> Result<String, String> {
        let workspace = Self::new(root)?;
        git_impl::create_branch(&workspace.inner, name).await
    }

    pub async fn git_commit(root: &str, message: &str, paths: &[String]) -> Result<String, String> {
        let workspace = Self::new(root)?;
        git_impl::commit(&workspace.inner, message, paths).await
    }

    pub async fn git_restore(root: &str, path: &str) -> Result<String, String> {
        let workspace = Self::new(root)?;
        git_impl::restore_file(&workspace.inner, path).await
    }

    pub async fn git_diff_files(root: &str) -> Result<Vec<GitFileDiff>, String> {
        let workspace = Self::new(root)?;
        git_impl::diff_files(&workspace.inner).await
    }
}

#[derive(Clone, Copy)]
enum Scan {
    List,
    Find,
    Search,
}

fn snapshot(path: &Path) -> Result<Option<Entry>, String> {
    match paths::kind(path)? {
        None => Ok(None),
        Some(paths::Kind::Directory) => Ok(Some(Entry::Directory)),
        Some(paths::Kind::File) if office::binary_extension(path).is_some() => {
            office::snapshot_file(path).map(|data| Some(Entry::Office(data)))
        }
        Some(paths::Kind::File) => Ok(Some(Entry::File(read_text(path)?))),
    }
}

fn apply(path: &Path, expected: &Option<Entry>, desired: &Option<Entry>) -> Result<(), String> {
    if &snapshot(path)? != expected {
        return Err("Путь изменён другой операцией. Обновите содержимое и повторите.".into());
    }
    let outcome = match desired {
        Some(Entry::File(text)) => {
            paths::validate_text(text)?;
            return write_atomic(path, text.as_bytes(), expected.is_some());
        }
        Some(Entry::Office(data)) => {
            return write_atomic(path, &office::decode_artifact(path, data)?, expected.is_some());
        }
        Some(Entry::Directory) => fs::create_dir(path),
        None if *expected == Some(Entry::Directory) => fs::remove_dir(path),
        None if expected.is_some() => fs::remove_file(path),
        None => return Ok(()),
    };
    outcome.map_err(safe_io)
}

fn write_atomic(path: &Path, bytes: &[u8], replace: bool) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or("У файла отсутствует родительская папка.")?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".giga-harness-")
        .tempfile_in(parent)
        .map_err(safe_io)?;
    if replace {
        let permissions = fs::symlink_metadata(path).map_err(safe_io)?.permissions();
        temporary
            .as_file()
            .set_permissions(permissions)
            .map_err(safe_io)?;
    }
    temporary.write_all(bytes).map_err(safe_io)?;
    temporary.as_file().sync_data().map_err(safe_io)?;
    let result = if replace {
        temporary.persist(path)
    } else {
        temporary.persist_noclobber(path)
    };
    result.map(|_| ()).map_err(|error| safe_io(error.error))
}

fn push_line(output: &mut String, line: &str) -> bool {
    if output.len() + line.len() < MAX_OUTPUT {
        output.push_str(line);
        output.push('\n');
        return true;
    }
    let remaining = MAX_OUTPUT - output.len();
    let marker = "\n[Вывод ограничен]\n";
    if remaining >= marker.len() {
        let mut limit = remaining - marker.len();
        while !line.is_char_boundary(limit) {
            limit -= 1;
        }
        output.push_str(&line[..limit]);
        output.push_str(marker);
    }
    false
}

fn safe_io(error: io::Error) -> String {
    format!("Операция с рабочей папкой не удалась ({:?}).", error.kind())
}

#[cfg(test)]
#[path = "workspace/tests.rs"]
mod tests;
