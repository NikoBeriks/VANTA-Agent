use super::{tool_models, vision_models, Connected, ConnectionChange, Desktop, Source};
use giga_harness::{
    provider::{catalog, validate_model_name, CustomCapabilities, Provider},
    store::{ConnectionChoice, Settings},
};
use serde::Deserialize;
use tauri::State;

#[tauri::command]
pub fn provider_presets() -> &'static [catalog::Preset] {
    catalog::PRESETS
}

#[tauri::command]
pub fn gemini_model_metadata() -> &'static [giga_harness::provider::gemini::Metadata] {
    giga_harness::provider::gemini::MODELS
}

#[tauri::command]
pub fn provider_profiles(state: State<'_, Desktop>) -> Result<Vec<ConnectionChoice>, String> {
    state.store.connection_choices()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogInput {
    preset: String,
    endpoint: Option<String>,
    key: String,
    profile: Option<String>,
    model: Option<String>,
    capabilities: CustomCapabilities,
    refresh: bool,
}

#[tauri::command]
pub async fn connect_catalog(
    input: CatalogInput,
    state: State<'_, Desktop>,
) -> Result<Connected, String> {
    let _change = ConnectionChange::begin(&state)?;
    let endpoint = catalog::endpoint(&input.preset, input.endpoint.as_deref())?;
    let (mut settings, _, _) = state.store.settings()?;
    settings.source = Source::Custom;
    settings.custom_base_url = Some(endpoint);
    settings.custom_profile = profile_name(input.profile.as_deref())?;
    settings.custom_capabilities = input.capabilities;
    let previous_model = settings.model.clone();
    let manual_model = input
        .model
        .as_deref()
        .map(validate_model_name)
        .transpose()?;
    settings.model = manual_model.unwrap_or_default().into();

    // A blank key can reuse credentials only at the same normalized endpoint.
    let key = if input.key.trim().is_empty() && input.refresh {
        state
            .store
            .connection_key(&settings)?
            .ok_or("Для обновления требуется сохранённое подключение")?
    } else {
        input.key.trim().to_owned()
    };
    state.store.validate_custom_key(&settings, &key)?;
    let provider = Provider::new_with_base(
        Source::Custom,
        key.clone(),
        None,
        settings.custom_base_url.clone(),
    )?
    .with_custom_capabilities(settings.custom_capabilities);

    let models = match provider.models().await {
        Ok(mut models) => {
            if let Some(model) = manual_model.filter(|model| !models.iter().any(|id| id == *model))
            {
                models.insert(0, model.into());
            }
            models
        }
        Err(error)
            if ["HTTP 404", "HTTP 405", "HTTP 501"]
                .iter()
                .any(|status| error.starts_with(status))
                || error.starts_with("У этого ключа нет доступных чатовых моделей") =>
        {
            vec![manual_model
                .ok_or("Сервис не предоставил каталог. Введите ID модели вручную.")?
                .into()]
        }
        Err(error) => return Err(error),
    };
    if !key.is_empty() && models.iter().any(|id| id.contains(&key)) {
        return Err("Каталог вернул недопустимый идентификатор модели".into());
    }
    settings.model = if let Some(model) = manual_model {
        model.into()
    } else if settings.free_first && !settings.free_only {
        let previous_free = settings.is_openrouter_free_model(&previous_model) && models.contains(&previous_model);
        if previous_free {
            previous_model
        } else {
            models.iter().find(|id| settings.is_openrouter_free_model(id))
                .or_else(|| models.iter().find(|id| *id == &previous_model))
                .unwrap_or(&models[0]).clone()
        }
    } else if models.contains(&previous_model) {
        previous_model
    } else {
        models[0].clone()
    };
    // Persisting and activating the connection is one database transaction.
    state
        .store
        .save_connection(&settings, &models, Some(&key))?;
    state
        .session
        .lock()
        .map_err(|error| error.to_string())?
        .provider = Some(provider);
    Ok(reply(settings, models))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileSelection {
    source: Source,
    endpoint: Option<String>,
    scope: Option<String>,
    model: String,
}

#[tauri::command]
pub fn select_provider_profile(
    selection: ProfileSelection,
    state: State<'_, Desktop>,
) -> Result<Connected, String> {
    let _change = ConnectionChange::begin(&state)?;
    if selection.source == Source::Mock {
        return Err("Выберите сохранённое подключение".into());
    }
    let (mut settings, _, _) = state.store.settings()?;
    settings.source = selection.source;
    if settings.source == Source::Custom {
        settings.custom_base_url = Some(giga_harness::provider::custom_endpoint(
            selection.endpoint.as_deref(),
        )?);
        settings.custom_profile = profile_name(selection.scope.as_deref())?;
    } else if settings.source == Source::Developers {
        settings.scope = selection
            .scope
            .ok_or("Для GigaChat Developers требуется тип доступа")?;
    }
    settings.model = validate_model_name(&selection.model)?.into();
    let models = state.store.activate_saved_connection(&settings, true)?;
    state
        .session
        .lock()
        .map_err(|error| error.to_string())?
        .provider = None;
    let (settings, _, _) = state.store.settings()?;
    Ok(reply(settings, models))
}

fn profile_name(input: Option<&str>) -> Result<String, String> {
    let name = input.unwrap_or_default().trim();
    if name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err("Имя подключения должно содержать до 64 символов без управляющих знаков".into());
    }
    Ok(name.into())
}

fn reply(settings: Settings, models: Vec<String>) -> Connected {
    Connected {
        vision_models: vision_models(&settings, &models),
        tool_models: tool_models(&settings, &models),
        recommended: settings.model.clone(),
        settings,
        models,
    }
}
