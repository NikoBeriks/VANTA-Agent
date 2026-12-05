use super::{crypt, local_error, Settings, Store};
use crate::provider::{Provider, Source};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;
use std::{
    fs::{File, OpenOptions},
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

const REQUEST_WINDOW_MS: i64 = 60_000;
const REQUESTS_PER_WINDOW: u32 = 25;
const MAX_PROFILES: u32 = 16;
const DEFAULT_NAME: &str = "Основной ключ";
const AUTH_COOLDOWN_MS: i64 = 300_000;
pub(crate) const MAX_QUEUE_WAIT: Duration = Duration::from_secs(60);

#[derive(Serialize)]
pub struct StudioKeyProfile {
    pub id: String,
    pub name: String,
    pub is_primary: bool,
    pub checked_at: Option<i64>,
    pub requests: u64,
    pub failed_requests: u64,
    pub tokens: u64,
    pub usage_reports: u64,
    pub cooldown_until: Option<i64>,
}

// Only this non-serializable type carries the decrypted key to the HTTP provider.
#[derive(Clone)]
pub(crate) struct StudioCredential {
    id: Option<String>,
    pub(crate) secret: String,
}

impl StudioCredential {
    pub(crate) fn transient(secret: String) -> Self {
        Self { id: None, secret }
    }
}

#[derive(Clone)]
pub(crate) struct StudioAccess {
    pub(crate) store: Store,
    pub(crate) credentials: Vec<StudioCredential>,
    pub(crate) ignore_auth_cooldown: bool,
}

pub(crate) struct StudioAttempt {
    store: Store,
    id: Option<String>,
    successful: bool,
}

impl StudioAttempt {
    pub(crate) fn finish(mut self, tokens: Option<u64>) -> Result<(), String> {
        self.successful = true;
        if let (Some(id), Some(tokens)) = (&self.id, tokens) {
            self.store
                .connection()?
                .execute(
                    "UPDATE studio_keys SET tokens=min(9223372036854775807,tokens+?1),
                   usage_reports=usage_reports+1 WHERE id=?2",
                    params![i64::try_from(tokens).unwrap_or(i64::MAX), id],
                )
                .map_err(local_error)?;
        }
        Ok(())
    }
}

impl Drop for StudioAttempt {
    fn drop(&mut self) {
        if !self.successful {
            if let Some(id) = &self.id {
                if let Ok(db) = self.store.connection() {
                    let _ = db.execute(
                        "UPDATE studio_keys SET failed_requests=failed_requests+1 WHERE id=?1",
                        [id],
                    );
                }
            }
        }
    }
}

pub(super) fn init(store: &Store) -> Result<(), String> {
    let mut db = store.connection()?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS studio_keys (
            id TEXT PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE UNIQUE, secret BLOB NOT NULL,
            models TEXT NOT NULL, is_primary INTEGER NOT NULL DEFAULT 0,
            checked_ms INTEGER, requests INTEGER NOT NULL DEFAULT 0,
            failed_requests INTEGER NOT NULL DEFAULT 0, tokens INTEGER NOT NULL DEFAULT 0,
            usage_reports INTEGER NOT NULL DEFAULT 0, cooldown_ms INTEGER NOT NULL DEFAULT 0);
         CREATE UNIQUE INDEX IF NOT EXISTS studio_primary ON studio_keys(is_primary) WHERE is_primary=1;
         CREATE TABLE IF NOT EXISTS studio_requests (at_ms INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS studio_cooldown (id INTEGER PRIMARY KEY CHECK(id=1), until_ms INTEGER NOT NULL);",
    ).map_err(local_error)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(local_error)?;
    migrate(&tx)?;
    tx.commit().map_err(local_error)
}

impl Store {
    pub fn studio_keys(&self) -> Result<Vec<StudioKeyProfile>, String> {
        let db = self.connection()?;
        let mut query = db.prepare(
            "SELECT id, name, is_primary, checked_ms, requests, failed_requests, tokens,
                    usage_reports, max(cooldown_ms, coalesce((SELECT until_ms FROM studio_cooldown WHERE id=1),0))
             FROM studio_keys ORDER BY is_primary DESC, rowid",
        ).map_err(local_error)?;
        let now = now_ms();
        let rows = query
            .query_map([], |row| {
                let checked_ms: Option<i64> = row.get(3)?;
                let until_ms = row.get::<_, i64>(8)?;
                Ok(StudioKeyProfile {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    is_primary: row.get(2)?,
                    checked_at: checked_ms.map(|ms| ms / 1_000),
                    requests: row.get(4)?,
                    failed_requests: row.get(5)?,
                    tokens: row.get(6)?,
                    usage_reports: row.get(7)?,
                    cooldown_until: (until_ms > now)
                        .then_some(until_ms.saturating_add(999) / 1_000),
                })
            })
            .map_err(local_error)?;
        rows.collect::<Result<_, _>>().map_err(local_error)
    }

    pub fn add_studio_key(
        &self,
        name: &str,
        key: &str,
        models: &[String],
    ) -> Result<String, String> {
        let name = validate_name(name)?;
        let key = key.trim();
        if key.is_empty() || name.contains(key) {
            return Err("Введите ключ и отдельное название профиля".into());
        }
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        if find_key(&tx, key)?.is_some() {
            return Err("Этот ключ уже сохранён в другом профиле".into());
        }
        let id = insert_profile(&tx, name, key, models)?;
        // Adding the first validated key also connects an unconfigured AI Studio session.
        let (settings_text, stored_models): (String, String) = tx
            .query_row("SELECT settings,models FROM prefs WHERE id=1", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(local_error)?
            .unwrap_or_default();
        let existing: Vec<String> = if stored_models.is_empty() {
            vec![]
        } else {
            serde_json::from_str(&stored_models).map_err(local_error)?
        };
        let settings = if settings_text.is_empty() {
            Settings::default()
        } else {
            serde_json::from_str(&settings_text).map_err(local_error)?
        };
        if settings.source == Source::Studio && existing.is_empty() {
            set_connection(&tx, settings, models)?;
        }
        tx.commit().map_err(local_error)?;
        Ok(id)
    }

    pub fn save_studio_connection(
        &self,
        settings: Settings,
        key: &str,
        models: &[String],
    ) -> Result<(), String> {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        let id = match find_key(&tx, key)? {
            Some(id) => {
                update_checked(&tx, &id, models)?;
                id
            }
            None => {
                let count = tx
                    .query_row("SELECT count(*) FROM studio_keys", [], |row| {
                        row.get::<_, u32>(0)
                    })
                    .map_err(local_error)?;
                let name = if count == 0 {
                    DEFAULT_NAME.to_owned()
                } else {
                    format!("AI Studio · {}", &Uuid::new_v4().simple().to_string()[..8])
                };
                insert_profile(&tx, &name, key, models)?
            }
        };
        set_primary(&tx, &id)?;
        set_connection(&tx, settings, models)?;
        tx.commit().map_err(local_error)
    }

    pub fn rename_studio_key(&self, id: &str, name: &str) -> Result<(), String> {
        let name = validate_name(name)?;
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        let profile = credential(&tx, id)?;
        if name.contains(profile.secret.as_str()) {
            return Err("Укажите отдельное название профиля".into());
        }
        if tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM studio_keys WHERE name=?1 AND id<>?2)",
                params![name, id],
                |r| r.get::<_, bool>(0),
            )
            .map_err(local_error)?
        {
            return Err("Профиль с таким названием уже существует".into());
        }
        tx.execute(
            "UPDATE studio_keys SET name=?1 WHERE id=?2",
            params![name, id],
        )
        .map_err(local_error)?;
        tx.commit().map_err(local_error)
    }

    pub fn make_studio_key_primary(&self, id: &str) -> Result<(), String> {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        set_primary(&tx, id)?;
        refresh_active_connection(&tx)?;
        tx.commit().map_err(local_error)
    }

    pub fn remove_studio_key(&self, id: &str) -> Result<(), String> {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        let was_primary = tx
            .query_row(
                "SELECT is_primary FROM studio_keys WHERE id=?1",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .optional()
            .map_err(local_error)?
            .ok_or("Профиль AI Studio не найден")?;
        tx.execute("DELETE FROM studio_keys WHERE id=?1", [id])
            .map_err(local_error)?;
        if was_primary {
            tx.execute(
                "UPDATE studio_keys SET is_primary=1 WHERE rowid=(SELECT min(rowid) FROM studio_keys)", [],
            ).map_err(local_error)?;
            refresh_active_connection(&tx)?;
        }
        tx.commit().map_err(local_error)
    }

    pub fn update_checked_studio_key(&self, id: &str, models: &[String]) -> Result<(), String> {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        update_checked(&tx, id, models)?;
        refresh_active_connection(&tx)?;
        tx.commit().map_err(local_error)
    }

    pub(crate) fn studio_access(
        &self,
        id: Option<&str>,
        model: Option<&str>,
    ) -> Result<StudioAccess, String> {
        let db = self.connection()?;
        let mut query = db
            .prepare(
                "SELECT id,secret,models FROM studio_keys WHERE (?1 IS NULL OR id=?1)
              ORDER BY is_primary DESC,rowid",
            )
            .map_err(local_error)?;
        let rows = query
            .query_map([id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(local_error)?;
        let mut credentials = vec![];
        for row in rows {
            let (id, encrypted, models) = row.map_err(local_error)?;
            let models: Vec<String> = serde_json::from_str(&models).map_err(local_error)?;
            if model.is_some_and(|model| !models.iter().any(|entry| entry == model)) {
                continue;
            }
            credentials.push(StudioCredential {
                id: Some(id),
                secret: decrypt(&encrypted)?,
            });
        }
        if credentials.is_empty() {
            return Err("Профиль AI Studio не найден или выбранная модель ему недоступна".into());
        }
        Ok(StudioAccess {
            store: self.clone(),
            credentials,
            ignore_auth_cooldown: false,
        })
    }

    pub fn configured_provider(
        &self,
        settings: &Settings,
        id: Option<&str>,
    ) -> Result<Provider, String> {
        if settings.source == Source::Studio {
            let primary = if id.is_none() { Some(self.studio_primary_key_id()?) } else { None };
            return Provider::with_studio_access(self.studio_access(id.or(primary.as_deref()), Some(&settings.model))?);
        }
        if id.is_some() {
            return Err("Профили ключей доступны при подключении AI Studio".into());
        }
        Provider::new_with_base(
            settings.source,
            self.connection_key(settings)?.unwrap_or_default(),
            Some(settings.scope.clone()),
            settings.custom_base_url.clone(),
        )
        .map(|provider| provider.with_custom_capabilities(settings.custom_capabilities))
    }

    pub fn studio_primary_key_id(&self) -> Result<String, String> {
        self.connection()?
            .query_row("SELECT id FROM studio_keys WHERE is_primary=1", [], |row| row.get(0))
            .optional()
            .map_err(local_error)?
            .ok_or_else(|| "Подключите основной ключ GigaChat AI Studio".into())
    }

    pub fn studio_key_provider(
        &self,
        id: Option<&str>,
        new_secret: Option<String>,
    ) -> Result<Provider, String> {
        let mut access = match new_secret {
            Some(secret) => {
                let db = self.connection()?;
                let credential = match find_key(&db, &secret)? {
                    Some(id) => StudioCredential {
                        id: Some(id),
                        secret,
                    },
                    None => StudioCredential::transient(secret),
                };
                StudioAccess {
                    store: self.clone(),
                    credentials: vec![credential],
                    ignore_auth_cooldown: true,
                }
            }
            None => {
                let primary = if id.is_none() { Some(self.studio_primary_key_id()?) } else { None };
                self.studio_access(id.or(primary.as_deref()), None)?
            }
        };
        access.ignore_auth_cooldown |= id.is_some();
        Provider::with_studio_access(access)
    }

    pub fn redaction_keys(&self) -> Result<Vec<String>, String> {
        let db = self.connection()?;
        let mut query = db.prepare("SELECT secret FROM studio_keys UNION ALL SELECT secret FROM provider_connections WHERE length(secret)>0 UNION ALL SELECT secret FROM prefs WHERE secret IS NOT NULL")
            .map_err(local_error)?;
        let secrets = query
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .map_err(local_error)?;
        secrets
            .map(|secret| decrypt(&secret.map_err(local_error)?))
            .collect()
    }

    pub(crate) async fn studio_queue(&self, deadline: Instant) -> Result<File, String> {
        let path = self.0.with_extension("studio-request.lock");
        loop {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.share_mode(0);
            }
            match options.open(&path) {
                Ok(file) => return Ok(file),
                Err(error) if error.raw_os_error() == Some(32) => {
                    wait(Duration::from_millis(150), deadline).await?;
                }
                Err(error) => return Err(local_error(error)),
            }
        }
    }

    pub(crate) async fn studio_attempt(
        &self,
        credential: &StudioCredential,
        deadline: Instant,
    ) -> Result<StudioAttempt, String> {
        loop {
            let delay = self.studio_admission(credential.id.as_deref())?;
            if delay.is_zero() {
                return Ok(StudioAttempt {
                    store: self.clone(),
                    id: credential.id.clone(),
                    successful: false,
                });
            }
            wait(delay, deadline).await?;
        }
    }

    fn studio_admission(&self, id: Option<&str>) -> Result<Duration, String> {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        let now = now_ms();
        tx.execute(
            "DELETE FROM studio_requests WHERE at_ms<=?1",
            [now - REQUEST_WINDOW_MS],
        )
        .map_err(local_error)?;
        let (count, oldest): (u32, Option<i64>) = tx
            .query_row("SELECT count(*),min(at_ms) FROM studio_requests", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(local_error)?;
        let shared = tx
            .query_row("SELECT until_ms FROM studio_cooldown WHERE id=1", [], |r| {
                r.get::<_, i64>(0)
            })
            .optional()
            .map_err(local_error)?
            .unwrap_or(0);
        let rate = if count >= REQUESTS_PER_WINDOW {
            oldest.unwrap_or(now).saturating_add(REQUEST_WINDOW_MS)
        } else {
            0
        };
        let delay = shared.max(rate).saturating_sub(now).max(0);
        if delay > 0 {
            return Ok(Duration::from_millis(delay as u64));
        }
        if let Some(id) = id {
            if tx
                .execute(
                    "UPDATE studio_keys SET requests=requests+1 WHERE id=?1",
                    [id],
                )
                .map_err(local_error)?
                == 0
            {
                return Err("Профиль AI Studio удалён".into());
            }
        }
        tx.execute("INSERT INTO studio_requests VALUES (?1)", [now])
            .map_err(local_error)?;
        tx.commit().map_err(local_error)?;
        Ok(Duration::ZERO)
    }

    pub(crate) fn set_studio_rate_cooldown(&self, delay: Duration) -> Result<(), String> {
        let until =
            now_ms().saturating_add(i64::try_from(delay.as_millis()).unwrap_or(i64::MAX / 2));
        self.connection()?.execute(
            "INSERT INTO studio_cooldown VALUES (1,?1) ON CONFLICT(id) DO UPDATE SET until_ms=max(until_ms,excluded.until_ms)",
            [until],
        ).map_err(local_error)?;
        Ok(())
    }

    pub(crate) fn set_studio_auth_cooldown(
        &self,
        credential: &StudioCredential,
    ) -> Result<(), String> {
        if let Some(id) = &credential.id {
            self.connection()?
                .execute(
                    "UPDATE studio_keys SET cooldown_ms=?1 WHERE id=?2",
                    params![now_ms() + AUTH_COOLDOWN_MS, id],
                )
                .map_err(local_error)?;
        }
        Ok(())
    }

    pub(crate) fn studio_credential_available(
        &self,
        credential: &StudioCredential,
    ) -> Result<bool, String> {
        let Some(id) = &credential.id else {
            return Ok(true);
        };
        self.connection()?
            .query_row(
                "SELECT cooldown_ms<=?1 FROM studio_keys WHERE id=?2",
                params![now_ms(), id],
                |r| r.get(0),
            )
            .optional()
            .map_err(local_error)
            .map(|available| available.unwrap_or(false))
    }
}

fn migrate(db: &Connection) -> Result<(), String> {
    let row: Option<(String, Vec<u8>, String)> = db
        .query_row(
            "SELECT settings,secret,models FROM prefs WHERE id=1 AND secret IS NOT NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(local_error)?;
    if let Some((settings, secret, models)) = row {
        if serde_json::from_str::<Settings>(&settings)
            .map_err(local_error)?
            .source
            == Source::Studio
        {
            db.execute(
                "INSERT INTO studio_keys(id,name,secret,models,is_primary)
                 SELECT ?1,?2,?3,?4,1 WHERE NOT EXISTS(SELECT 1 FROM studio_keys)",
                params![Uuid::new_v4().to_string(), DEFAULT_NAME, secret, models],
            )
            .map_err(local_error)?;
            db.execute("UPDATE prefs SET secret=NULL WHERE id=1", [])
                .map_err(local_error)?;
        }
    }
    Ok(())
}

fn insert_profile(
    tx: &Transaction<'_>,
    name: &str,
    key: &str,
    models: &[String],
) -> Result<String, String> {
    let count = tx
        .query_row("SELECT count(*) FROM studio_keys", [], |r| {
            r.get::<_, u32>(0)
        })
        .map_err(local_error)?;
    if count >= MAX_PROFILES {
        return Err("Достигнут предел числа профилей AI Studio".into());
    }
    if tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM studio_keys WHERE name=?1)",
            [name],
            |r| r.get::<_, bool>(0),
        )
        .map_err(local_error)?
    {
        return Err("Профиль с таким названием уже существует".into());
    }
    let encrypted = crypt(key.as_bytes(), true)?;
    let id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO studio_keys(id,name,secret,models,is_primary,checked_ms) VALUES (?1,?2,?3,?4,?5,?6)",
        params![id, name, encrypted, serde_json::to_string(models).map_err(local_error)?, count == 0, now_ms()],
    ).map_err(local_error)?;
    Ok(id)
}

fn find_key(db: &Connection, key: &str) -> Result<Option<String>, String> {
    let mut query = db
        .prepare("SELECT id,secret FROM studio_keys")
        .map_err(local_error)?;
    let rows = query
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
        .map_err(local_error)?;
    for row in rows {
        let (id, encrypted) = row.map_err(local_error)?;
        if key == decrypt(&encrypted)? {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn credential(db: &Connection, id: &str) -> Result<StudioCredential, String> {
    let secret = db
        .query_row("SELECT secret FROM studio_keys WHERE id=?1", [id], |r| {
            r.get::<_, Vec<u8>>(0)
        })
        .optional()
        .map_err(local_error)?
        .ok_or("Профиль AI Studio не найден")?;
    Ok(StudioCredential {
        id: Some(id.to_owned()),
        secret: decrypt(&secret)?,
    })
}

fn update_checked(tx: &Transaction<'_>, id: &str, models: &[String]) -> Result<(), String> {
    if tx
        .execute(
            "UPDATE studio_keys SET models=?1,checked_ms=?2,cooldown_ms=0 WHERE id=?3",
            params![
                serde_json::to_string(models).map_err(local_error)?,
                now_ms(),
                id
            ],
        )
        .map_err(local_error)?
        == 0
    {
        return Err("Профиль AI Studio не найден".into());
    }
    Ok(())
}

fn set_primary(tx: &Transaction<'_>, id: &str) -> Result<(), String> {
    tx.execute("UPDATE studio_keys SET is_primary=0 WHERE is_primary=1", [])
        .map_err(local_error)?;
    if tx
        .execute("UPDATE studio_keys SET is_primary=1 WHERE id=?1", [id])
        .map_err(local_error)?
        == 0
    {
        return Err("Профиль AI Studio не найден".into());
    }
    Ok(())
}

fn refresh_active_connection(tx: &Transaction<'_>) -> Result<(), String> {
    let settings: Option<String> = tx
        .query_row("SELECT settings FROM prefs WHERE id=1", [], |r| r.get(0))
        .optional()
        .map_err(local_error)?;
    if let Some(settings) = settings {
        let settings: Settings = serde_json::from_str(&settings).map_err(local_error)?;
        if settings.source == Source::Studio {
            let raw: String = tx
                .query_row(
                    "SELECT models FROM studio_keys WHERE is_primary=1",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .map_err(local_error)?
                .unwrap_or_else(|| "[]".into());
            let models: Vec<String> = serde_json::from_str(&raw).map_err(local_error)?;
            set_connection(tx, settings, &models)?;
        }
    }
    Ok(())
}

pub(super) fn set_connection(
    tx: &Transaction<'_>,
    mut settings: Settings,
    models: &[String],
) -> Result<(), String> {
    if !models.contains(&settings.model) {
        settings.model = models.first().cloned().unwrap_or_default();
    }
    tx.execute(
        "INSERT INTO prefs VALUES (1,?1,?2,NULL)
         ON CONFLICT(id) DO UPDATE SET settings=excluded.settings, models=excluded.models, secret=NULL",
        params![serde_json::to_string(&settings).map_err(local_error)?, serde_json::to_string(models).map_err(local_error)?],
    ).map_err(local_error)?;
    Ok(())
}

fn validate_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err("Название профиля должно содержать от 1 до 64 символов".into());
    }
    Ok(name)
}

fn decrypt(encrypted: &[u8]) -> Result<String, String> {
    String::from_utf8(crypt(encrypted, false)?).map_err(local_error)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

async fn wait(delay: Duration, deadline: Instant) -> Result<(), String> {
    if delay >= deadline.saturating_duration_since(Instant::now()) {
        return Err("Очередь AI Studio приостановлена общим лимитом. Повторите позже".into());
    }
    tokio::time::sleep(delay).await;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn legacy_studio_secret_migrates_once_and_does_not_return_after_removal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.db");
        let store = Store::open(&path).unwrap();
        let settings = Settings {
            model: "test-model".into(),
            ..Settings::default()
        };
        let raw_settings = serde_json::to_string(&settings).unwrap();
        let encrypted = crypt(b"legacy-fixture-secret", true).unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "INSERT INTO prefs VALUES (1,?1,'[\"test-model\"]',?2)",
                params![raw_settings, encrypted],
            )
            .unwrap();

        let store = Store::open(&path).unwrap();
        let profiles = store.studio_keys().unwrap();
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0].is_primary);
        assert!(store.settings().unwrap().2);
        assert_eq!(
            store.key().unwrap().as_deref(),
            Some("legacy-fixture-secret")
        );
        let json = serde_json::to_string(&profiles).unwrap();
        assert!(!json.contains("legacy-fixture-secret"));
        store.remove_studio_key(&profiles[0].id).unwrap();
        let reopened = Store::open(&path).unwrap();
        assert!(reopened.studio_keys().unwrap().is_empty());
        assert!(!reopened.settings().unwrap().2);
        assert!(reopened.key().unwrap().is_none());
    }

    #[test]
    fn two_store_handles_share_all_request_slots_between_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.db");
        let desktop = Store::open(&path).unwrap();
        let worker = Store::open(&path).unwrap();
        let models = ["test-model".to_owned()];
        let first = desktop
            .add_studio_key("Main", "main-secret", &models)
            .unwrap();
        let other = desktop
            .add_studio_key("Worker", "worker-secret", &models)
            .unwrap();
        for _ in 0..24 {
            assert!(desktop.studio_admission(Some(&first)).unwrap().is_zero());
        }
        assert!(worker.studio_admission(Some(&other)).unwrap().is_zero());
        assert!(!desktop.studio_admission(Some(&first)).unwrap().is_zero());
        assert!(!worker.studio_admission(Some(&other)).unwrap().is_zero());
        let profiles = worker.studio_keys().unwrap();
        assert_eq!((profiles[0].requests, profiles[1].requests), (24, 1));
    }
}
