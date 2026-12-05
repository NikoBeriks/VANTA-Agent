use super::*;
use crate::provider::local_endpoint;

struct Binding {
    source: &'static str,
    endpoint: String,
    scope: String,
}

impl Binding {
    fn from_settings(settings: &Settings) -> Result<Option<Self>, String> {
        Ok(Some(match settings.source {
            Source::Custom => Self {
                source: "custom",
                endpoint: custom_endpoint(settings.custom_base_url.as_deref())?,
                scope: settings.custom_profile.clone(),
            },
            Source::Developers => {
                if !matches!(
                    settings.scope.as_str(),
                    "GIGACHAT_API_PERS" | "GIGACHAT_API_B2B" | "GIGACHAT_API_CORP"
                ) {
                    return Err("Неизвестный тип доступа GigaChat Developers".into());
                }
                Self {
                    source: "developers",
                    endpoint: DEVELOPERS_BASE.into(),
                    scope: settings.scope.clone(),
                }
            }
            Source::Studio | Source::Mock => return Ok(None),
        }))
    }
}

#[derive(Serialize)]
pub struct ConnectionChoice {
    pub source: Source,
    pub endpoint: String,
    pub scope: String,
    pub models: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct ModelProfile {
    models: Vec<String>,
    capabilities: CustomCapabilities,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredModels {
    Profile(ModelProfile),
    Legacy(Vec<String>),
}

fn saved_settings(db: &Connection) -> Result<Option<(Settings, Vec<String>)>, String> {
    let row: Option<(String, String)> = db
        .query_row("SELECT settings, models FROM prefs WHERE id=1", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .map_err(local_error)?;
    row.map(|(settings, models)| {
        Ok((
            serde_json::from_str(&settings).map_err(local_error)?,
            serde_json::from_str(&models).map_err(local_error)?,
        ))
    })
    .transpose()
}

fn profile(db: &Connection, binding: &Binding) -> Result<Option<Vec<u8>>, String> {
    db.query_row(
        "SELECT secret FROM provider_connections WHERE source=?1 AND endpoint=?2 AND scope=?3",
        params![binding.source, binding.endpoint, binding.scope],
        |row| row.get(0),
    )
    .optional()
    .map_err(local_error)
}

fn primary_studio_key(db: &Connection) -> Result<Option<Vec<u8>>, String> {
    db.query_row(
        "SELECT secret FROM studio_keys WHERE is_primary=1",
        [],
        |row| row.get(0),
    )
    .optional()
    .map_err(local_error)
}

fn decode(secret: &[u8]) -> Result<String, String> {
    if secret.is_empty() {
        return Ok(String::new());
    }
    String::from_utf8(crypt(secret, false)?).map_err(local_error)
}

pub(super) fn init(store: &Store) -> Result<(), String> {
    let mut db = store.connection()?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(local_error)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS provider_connections (
            source TEXT NOT NULL, endpoint TEXT NOT NULL, scope TEXT NOT NULL,
            models TEXT NOT NULL, secret BLOB NOT NULL,
            PRIMARY KEY (source, endpoint, scope)
        );",
    )
    .map_err(local_error)?;
    let legacy: Option<Vec<u8>> = tx
        .query_row(
            "SELECT secret FROM prefs WHERE id=1 AND secret IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(local_error)?;
    if let Some(secret) = legacy {
        if let Some((mut settings, models)) = saved_settings(&tx)? {
            settings.custom_base_url = custom_endpoint(settings.custom_base_url.as_deref()).ok();
            tx.execute(
                "UPDATE prefs SET settings=?1 WHERE id=1",
                [serde_json::to_string(&settings).map_err(local_error)?],
            )
            .map_err(local_error)?;
            let identity = match settings.source {
                Source::Custom => Some(("custom", "", "")),
                Source::Developers => Some((
                    "developers",
                    Binding::from_settings(&settings)
                        .ok()
                        .flatten()
                        .map_or("", |_| DEVELOPERS_BASE),
                    settings.scope.as_str(),
                )),
                Source::Mock | Source::Studio => None,
            };
            if let Some((source, endpoint, scope)) = identity {
                tx.execute(
                    "INSERT OR IGNORE INTO provider_connections VALUES (?1,?2,?3,?4,?5)",
                    params![
                        source,
                        endpoint,
                        scope,
                        serde_json::to_string(&models).map_err(local_error)?,
                        secret
                    ],
                )
                .map_err(local_error)?;
            }
        }
        tx.execute("UPDATE prefs SET secret=NULL WHERE id=1", [])
            .map_err(local_error)?;
    }
    tx.commit().map_err(local_error)
}

impl Store {
    pub fn settings(&self) -> Result<(Settings, Vec<String>, bool), String> {
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(local_error)?;
        let Some((settings, models)) = saved_settings(&tx)? else {
            return Ok((Settings::default(), vec![], false));
        };
        let has_key = match settings.source {
            Source::Studio => primary_studio_key(&tx)?.is_some(),
            Source::Mock => true,
            _ => match Binding::from_settings(&settings).ok().flatten() {
                Some(binding) => profile(&tx, &binding)?.is_some(),
                None => false,
            },
        };
        let connected = !models.is_empty() && has_key;
        Ok((settings, models, connected))
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), String> {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        let mut settings = settings.clone();
        let old = saved_settings(&tx)?.map(|(old, _)| old).unwrap_or_default();
        settings.source = old.source;
        settings.scope = old.scope;
        settings.custom_base_url = old.custom_base_url;
        settings.custom_profile = old.custom_profile;
        settings.custom_capabilities = old.custom_capabilities;
        let settings = serde_json::to_string(&settings).map_err(local_error)?;
        tx.execute(
            "INSERT INTO prefs VALUES (1,?1,'[]',NULL) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",
            [settings],
        ).map_err(local_error)?;
        tx.commit().map_err(local_error)
    }

    pub fn save_connection(
        &self,
        settings: &Settings,
        models: &[String],
        key: Option<&str>,
    ) -> Result<(), String> {
        if let (Source::Studio, Some(key)) = (settings.source, key) {
            return self.save_studio_connection(settings.clone(), key, models);
        }
        if !matches!(settings.source, Source::Mock) && key.is_none() {
            return self.activate_connection(settings).map(|_| ());
        }
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        let mut settings = settings.clone();
        if let Some(binding) = Binding::from_settings(&settings)? {
            let key = key.ok_or("Введите API-ключ выбранного провайдера")?;
            if settings.source == Source::Custom {
                prevent_custom_key_reuse(&tx, &binding, key)?;
                settings.custom_base_url = Some(binding.endpoint.clone());
            }
            tx.execute(
                "INSERT INTO provider_connections VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(source, endpoint, scope) DO UPDATE SET
                     models=excluded.models, secret=excluded.secret",
                params![
                    binding.source,
                    binding.endpoint,
                    binding.scope,
                    serde_json::to_string(&ModelProfile {
                        models: models.to_vec(),
                        capabilities: settings.custom_capabilities,
                    })
                    .map_err(local_error)?,
                    if key.is_empty() && local_endpoint(&binding.endpoint) {
                        Vec::new()
                    } else {
                        crypt(key.as_bytes(), true)?
                    }
                ],
            )
            .map_err(local_error)?;
        }
        studio::set_connection(&tx, settings, models)?;
        tx.commit().map_err(local_error)
    }

    pub fn activate_connection(&self, settings: &Settings) -> Result<Vec<String>, String> {
        self.activate_saved_connection(settings, false)
    }

    pub fn activate_saved_connection(&self, settings: &Settings, require_model: bool) -> Result<Vec<String>, String> {
        let reconnect = "Переподключите профиль и введите API-ключ";
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(local_error)?;
        let mut settings = settings.clone();
        let raw: Option<String> = match Binding::from_settings(&settings)? {
            Some(binding) => {
                if settings.source == Source::Custom {
                    settings.custom_base_url = Some(binding.endpoint.clone());
                }
                tx.query_row(
                    "SELECT models FROM provider_connections WHERE source=?1 AND endpoint=?2 AND scope=?3",
                    params![binding.source, binding.endpoint, binding.scope],
                    |row| row.get(0),
                ).optional().map_err(local_error)?
            }
            None if settings.source == Source::Studio => tx
                .query_row(
                    "SELECT models FROM studio_keys WHERE is_primary=1",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(local_error)?,
            None => None,
        };
        let models = match serde_json::from_str(&raw.ok_or(reconnect)?).map_err(local_error)? {
            StoredModels::Profile(profile) => {
                if settings.source == Source::Custom {
                    settings.custom_capabilities = profile.capabilities;
                }
                profile.models
            }
            StoredModels::Legacy(models) => {
                if settings.source == Source::Custom {
                    settings.custom_capabilities = CustomCapabilities::default();
                }
                models
            }
        };
        if models.is_empty() {
            return Err(reconnect.into());
        }
        if require_model && !models.contains(&settings.model) {
            return Err("Модель отсутствует в сохранённом подключении".into());
        }
        studio::set_connection(&tx, settings, &models)?;
        tx.commit().map_err(local_error)?;
        Ok(models)
    }

    pub fn validate_custom_key(&self, settings: &Settings, key: &str) -> Result<(), String> {
        if settings.source == Source::Custom && !key.is_empty() {
            if settings.model.contains(key)
                || settings
                    .custom_base_url
                    .as_deref()
                    .is_some_and(|url| url.contains(key))
            {
                return Err("Модель и адрес API должны быть указаны отдельно от ключа".into());
            }
            if let Some(binding) = Binding::from_settings(settings)? {
                prevent_custom_key_reuse(&self.connection()?, &binding, key)?;
            }
        }
        Ok(())
    }

    pub fn connection_key(&self, settings: &Settings) -> Result<Option<String>, String> {
        let db = self.connection()?;
        let secret = match settings.source {
            Source::Studio => primary_studio_key(&db)?,
            Source::Mock => None,
            _ => {
                let binding = Binding::from_settings(settings)?.ok_or("Не указан профиль API")?;
                Some(profile(&db, &binding)?.ok_or("Переподключите профиль и введите API-ключ")?)
            }
        };
        secret.as_deref().map(decode).transpose()
    }

    pub fn connection_choices(&self) -> Result<Vec<ConnectionChoice>, String> {
        let db = self.connection()?;
        let mut query = db.prepare(
            "SELECT source, endpoint, scope, models FROM provider_connections WHERE endpoint<>'' ORDER BY source, endpoint, scope",
        ).map_err(local_error)?;
        let rows = query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?))
        }).map_err(local_error)?;
        let mut choices = Vec::new();
        for row in rows {
            let (source, endpoint, scope, raw) = row.map_err(local_error)?;
            let source = match source.as_str() {
                "custom" => Source::Custom,
                "developers" => Source::Developers,
                _ => continue,
            };
            let models = match serde_json::from_str(&raw).map_err(local_error)? {
                StoredModels::Profile(profile) => profile.models,
                StoredModels::Legacy(models) => models,
            };
            if !models.is_empty() {
                choices.push(ConnectionChoice { source, endpoint, scope, models });
            }
        }
        let studio: Option<String> = db.query_row(
            "SELECT models FROM studio_keys WHERE is_primary=1", [], |row| row.get(0),
        ).optional().map_err(local_error)?;
        if let Some(studio) = studio {
            let models: Vec<String> = serde_json::from_str(&studio).map_err(local_error)?;
            if !models.is_empty() {
                choices.insert(0, ConnectionChoice { source: Source::Studio, endpoint: String::new(), scope: String::new(), models });
            }
        }
        Ok(choices)
    }

    pub fn key(&self) -> Result<Option<String>, String> {
        let (settings, _, connected) = self.settings()?;
        if connected {
            self.connection_key(&settings)
        } else {
            Ok(None)
        }
    }
}

fn prevent_custom_key_reuse(db: &Connection, binding: &Binding, key: &str) -> Result<(), String> {
    if key.is_empty() { return Ok(()); }
    let mut statement = db.prepare(
        "SELECT secret FROM provider_connections WHERE source='custom' AND endpoint<>'' AND endpoint<>?1",
    ).map_err(local_error)?;
    let other_secrets = statement
        .query_map([&binding.endpoint], |row| row.get::<_, Vec<u8>>(0))
        .map_err(local_error)?;
    for secret in other_secrets {
        if decode(&secret.map_err(local_error)?)? == key {
            return Err("Для нового адреса API укажите другой ключ".into());
        }
    }
    Ok(())
}
