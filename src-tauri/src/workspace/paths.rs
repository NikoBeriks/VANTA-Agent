use super::{safe_io, MAX_FILE};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(super) const MAX_DEPTH: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Directory,
}

pub(crate) struct RelativePath {
    segments: Vec<String>,
    name: String,
}

impl RelativePath {
    pub(crate) fn parse(text: &str, allow_root: bool) -> Result<Self, String> {
        if allow_root && text == "." {
            return Ok(Self {
                segments: Vec::new(),
                name: ".".into(),
            });
        }
        let parts: Vec<_> = text.split(['/', '\\']).collect();
        if text.len() > 512
            || parts.len() > MAX_DEPTH
            || parts.iter().any(|part| !safe_segment(part))
        {
            return Err(
                "Путь должен указывать на доступный файл или папку внутри рабочего пространства."
                    .into(),
            );
        }
        Ok(Self {
            segments: parts.iter().map(|&part| part.to_owned()).collect(),
            name: parts.join("/"),
        })
    }

    pub(super) fn depth(&self) -> usize {
        self.segments.len()
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn key(&self) -> String {
        if cfg!(windows) {
            self.name.to_lowercase()
        } else {
            self.name.clone()
        }
    }
}

fn safe_segment(segment: &str) -> bool {
    if segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.len() > 180
        || segment.ends_with([' ', '.'])
        || segment
            .chars()
            .any(|c| c.is_control() || r#"<>:"|?*~"#.contains(c))
    {
        return false;
    }
    let lower = segment.to_lowercase();
    let stem = lower.split('.').next().unwrap_or("").trim_end();
    if matches!(stem, "con" | "conin$" | "conout$" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
    {
        return false;
    }
    !restricted(&lower)
}

pub(super) const BLOCKED_NAMES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".kube",
    "node_modules",
    "target",
    "dist",
    "build",
    "coverage",
    ".next",
    ".venv",
    "venv",
    ".pnpm-store",
    "__pycache__",
    ".pytest_cache",
    ".turbo",
    ".npmrc",
    ".pypirc",
    ".netrc",
    "_netrc",
    ".git-credentials",
    "credentials",
    "credentials.json",
    "credentials.yml",
    "credentials.yaml",
    "credentials.toml",
    "secrets",
    "secrets.json",
    "secrets.yml",
    "secrets.yaml",
    "secrets.toml",
    "kubeconfig",
];
pub(super) const BLOCKED_PATTERNS: &[&str] = &[
    ".env*",
    ".giga-harness-*",
    "id_*",
    "*.pem",
    "*.key",
    "*.pfx",
    "*.p12",
    "*.jks",
    "*.keystore",
    "*.kdbx",
];

fn restricted(lower: &str) -> bool {
    BLOCKED_NAMES.contains(&lower)
        || BLOCKED_PATTERNS.iter().any(|pattern| {
            if let Some(suffix) = pattern.strip_prefix('*') {
                lower.ends_with(suffix)
            } else {
                lower.starts_with(pattern.trim_end_matches('*'))
            }
        })
}

pub(crate) struct Root {
    path: PathBuf,
    _guard: Option<File>,
}

impl Root {
    pub(crate) fn new(input: &str) -> Result<Self, String> {
        let path = Path::new(input);
        if !path.is_absolute() {
            return Err("Выберите абсолютный путь к рабочей папке.".into());
        }
        #[cfg(windows)]
        if !matches!(
            path.components().next(),
            Some(std::path::Component::Prefix(prefix))
                if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
        ) {
            return Err("Рабочая папка должна находиться на локальном диске Windows.".into());
        }
        if kind(path)? != Some(Kind::Directory) {
            return Err("Рабочая папка не найдена.".into());
        }
        let path = fs::canonicalize(path).map_err(safe_io)?;
        let guard = guard_directory(&path)?;
        Ok(Self {
            path,
            _guard: guard,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn resolve(&self, input: &str, allow_root: bool) -> Result<Resolved, String> {
        let parsed = RelativePath::parse(input, allow_root)?;
        let mut path = self.path.clone();
        let mut guards = Vec::new();
        for (index, segment) in parsed.segments.iter().enumerate() {
            path.push(segment);
            if index + 1 < parsed.depth() {
                if let Some(guard) = guard_directory(&path)? {
                    guards.push(guard);
                }
            }
        }
        let relative = if kind(&path)?.is_some() && parsed.depth() > 0 {
            path = fs::canonicalize(&path).map_err(safe_io)?;
            let relative = path
                .strip_prefix(&self.path)
                .map_err(|_| "Путь находится за пределами рабочей папки.")?;
            RelativePath::parse(
                relative.to_str().ok_or("Недопустимая кодировка пути.")?,
                false,
            )?
        } else {
            parsed
        };
        Ok(Resolved {
            path,
            relative,
            _guards: guards,
        })
    }
}

pub(crate) struct Resolved {
    pub(crate) path: PathBuf,
    pub(crate) relative: RelativePath,
    _guards: Vec<File>,
}

impl Resolved {
    pub(crate) fn kind(&self) -> Result<Option<Kind>, String> {
        kind(&self.path)
    }
}

pub(crate) fn kind(path: &Path) -> Result<Option<Kind>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_reparse(&metadata) => {
            Err("Символьные ссылки и точки повторной обработки закрыты.".into())
        }
        Ok(metadata) if metadata.is_file() => Ok(Some(Kind::File)),
        Ok(metadata) if metadata.is_dir() => Ok(Some(Kind::Directory)),
        Ok(_) => Err("Разрешены только обычные файлы и папки.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(safe_io(error)),
    }
}

pub(crate) fn is_reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub(crate) fn guard_directory(path: &Path) -> Result<Option<File>, String> {
    if kind(path)? != Some(Kind::Directory) {
        return Err("Родительская папка не существует.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        let file = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(safe_io)?;
        let metadata = file.metadata().map_err(safe_io)?;
        if is_reparse(&metadata) || !metadata.is_dir() {
            return Err("Путь изменён или указывает на ссылку.".into());
        }
        Ok(Some(file))
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

pub(super) fn read_text(path: &Path) -> Result<String, String> {
    read_open_text(&open_text_file(path)?)
}

pub(super) fn open_text_file(path: &Path) -> Result<File, String> {
    open_regular_file(path, MAX_FILE)
}

pub(super) fn open_regular_file(path: &Path, max_bytes: usize) -> Result<File, String> {
    if kind(path)? != Some(Kind::File) {
        return Err("Файл не найден или не является обычным файлом.".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ);
    }
    let file = options.open(path).map_err(safe_io)?;
    let metadata = file.metadata().map_err(safe_io)?;
    if is_reparse(&metadata) || !metadata.is_file() || link_count(&file)? != 1 {
        return Err("Ссылки на другие файлы недоступны.".into());
    }
    if metadata.len() > max_bytes as u64 {
        return Err(format!("Файл превышает лимит {} КиБ.", max_bytes / 1024));
    }
    Ok(file)
}

pub(super) fn read_open_text(file: &File) -> Result<String, String> {
    let mut data = Vec::new();
    file.take((MAX_FILE + 1) as u64)
        .read_to_end(&mut data)
        .map_err(safe_io)?;
    let text = String::from_utf8(data).map_err(|_| "Доступны только текстовые файлы UTF-8.")?;
    validate_text(&text)?;
    Ok(text)
}

#[cfg(windows)]
pub(super) fn verify_open_path(file: &File, expected: &Path) -> Result<(), String> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

    let handle = file.as_raw_handle();
    // The File owns the handle for the duration of both Win32 calls.
    let capacity = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, 0) };
    if capacity == 0 || capacity > 32768 {
        return Err("Не удалось проверить открытый путь файла навыка.".into());
    }
    let mut buffer = vec![0u16; capacity as usize];
    let count = unsafe { GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), capacity, 0) };
    if count == 0 || count >= capacity {
        return Err("Не удалось проверить открытый путь файла навыка.".into());
    }
    let opened = std::ffi::OsString::from_wide(&buffer[..count as usize]);
    if Path::new(&opened) != expected {
        return Err("Путь файла навыка изменился при открытии.".into());
    }
    Ok(())
}

pub(super) fn validate_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_FILE {
        return Err("Файл превышает лимит 128 КиБ.".into());
    }
    if text.contains('\0') {
        return Err("Доступны только текстовые файлы UTF-8.".into());
    }
    if contains_private_key(text) {
        return Err("Файл содержит закрытый ключ и не передан модели.".into());
    }
    Ok(())
}

pub(super) fn contains_private_key(text: &str) -> bool {
    text.lines()
        .any(|line| line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----"))
}

#[cfg(windows)]
fn link_count(file: &File) -> Result<u64, String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut data = BY_HANDLE_FILE_INFORMATION::default();
    // The Rust file keeps the handle valid and data lives for the duration of this call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut data) } == 0 {
        return Err(safe_io(io::Error::last_os_error()));
    }
    Ok(u64::from(data.nNumberOfLinks))
}

#[cfg(unix)]
fn link_count(file: &File) -> Result<u64, String> {
    use std::os::unix::fs::MetadataExt;
    file.metadata()
        .map(|metadata| metadata.nlink())
        .map_err(safe_io)
}

#[cfg(windows)]
pub(super) fn move_new(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let source: Vec<u16> = source.as_os_str().encode_wide().chain([0]).collect();
    let destination: Vec<u16> = destination.as_os_str().encode_wide().chain([0]).collect();
    // Both paths are NUL-terminated, checked relative paths and outlive the Win32 call.
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn move_new(source: &Path, destination: &Path) -> io::Result<()> {
    // Creating a hard link fails atomically if destination already exists.
    fs::hard_link(source, destination)?;
    if let Err(error) = fs::remove_file(source) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    Ok(())
}
