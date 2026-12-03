use super::*;

pub(super) fn configure(
    mut client: reqwest::ClientBuilder,
    source: Source,
    key: &str,
    base: String,
) -> Result<(reqwest::ClientBuilder, String, String), String> {
    let Some(port) = std::env::var_os("VANTA_LOCAL_API_PORT") else {
        return Ok((client, base, DEVELOPERS_OAUTH.into()));
    };
    let port = port
        .to_str()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|port| *port > 0)
        .ok_or("Некорректный тестовый порт")?;
    if source != Source::Mock && !key.starts_with("fixture-vanta-") {
        return Err("Для локального стенда нужен фиктивный ключ".into());
    }
    let https = format!("https://127.0.0.1:{port}");
    let http = format!("http://127.0.0.1:{port}");
    let base = match source {
        Source::Studio => format!("{http}/studio/v1"),
        Source::Developers => format!("{http}/developers/v1"),
        Source::Custom => {
            let path = base
                .strip_prefix(&https)
                .filter(|path| path.starts_with('/'))
                .ok_or("Стенд принимает только адрес 127.0.0.1 на тестовом порту")?;
            format!("{http}{path}")
        }
        Source::Mock => base,
    };
    client = client.https_only(false).no_proxy();
    Ok((client, base, format!("{http}/developers/oauth")))
}

pub(super) fn validate_studio_credentials(access: &StudioAccess) -> Result<(), String> {
    if std::env::var_os("VANTA_LOCAL_API_PORT").is_some()
        && access
            .credentials
            .iter()
            .any(|credential| !credential.secret.starts_with("fixture-vanta-"))
    {
        return Err("Для локального стенда нужны фиктивные ключи AI Studio".into());
    }
    Ok(())
}
