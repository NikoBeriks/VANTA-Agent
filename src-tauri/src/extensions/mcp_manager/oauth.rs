use super::McpSecretPayload;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const CALLBACK_PATH: &str = "/oauth/callback";
const MAX_REPLY: usize = 64 * 1024;
const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(180);
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Deserialize, Serialize)]
pub(super) struct Config {
    authorization_url: String,
    token_url: String,
    client_id: String,
    client_secret: Option<String>,
    scopes: Option<String>,
}

impl Config {
    pub(super) fn from_payload(payload: &McpSecretPayload) -> Result<Self, String> {
        let client_id = required(
            payload.oauth_client_id.as_deref(),
            "Укажите OAuth Client ID",
        )?;
        let authorization_url = crate::mcp::endpoint(required(
            payload.oauth_auth_url.as_deref(),
            "Укажите HTTPS Authorization URL для OAuth 2.0",
        )?)?;
        let token_url = crate::mcp::endpoint(required(
            payload.oauth_token_url.as_deref(),
            "Укажите HTTPS Token URL для OAuth 2.0",
        )?)?;
        Ok(Self {
            authorization_url: authorization_url.into(),
            token_url: token_url.into(),
            client_id: client_id.into(),
            client_secret: optional(payload.oauth_client_secret.as_deref()),
            scopes: optional(payload.oauth_scopes.as_deref()),
        })
    }

    pub(super) async fn authorize(
        &self,
        open_browser: impl FnOnce(&Url) -> Result<(), String>,
    ) -> Result<Token, String> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| "Не удалось открыть локальный порт OAuth")?;
        let port = listener
            .local_addr()
            .map_err(|_| "Не удалось определить порт OAuth")?
            .port();
        let redirect = Url::parse(&format!("http://127.0.0.1:{port}{}", self.callback_path()))
            .map_err(|_| "Некорректный адрес возврата OAuth")?;
        let state = random_value()?;
        let verifier = random_value()?;
        let challenge = pkce_challenge(&verifier);
        let mut authorize_url = crate::mcp::endpoint(&self.authorization_url)?;
        {
            let mut query = authorize_url.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", &self.client_id)
                .append_pair("redirect_uri", redirect.as_str())
                .append_pair("state", &state)
                .append_pair("code_challenge", &challenge)
                .append_pair("code_challenge_method", "S256");
            if let Some(scopes) = &self.scopes {
                query.append_pair("scope", scopes);
            }
        }
        open_browser(&authorize_url)?;
        let code = timeout(
            AUTHORIZATION_TIMEOUT,
            wait_for_code(listener, &redirect, &state),
        )
        .await
        .map_err(|_| "Истекло время входа OAuth")??;
        timeout(EXCHANGE_TIMEOUT, self.exchange(&redirect, &code, &verifier))
            .await
            .map_err(|_| "Истекло время запроса токена OAuth")?
    }

    fn callback_path(&self) -> String {
        let binding = format!(
            "{}\n{}\n{}",
            self.authorization_url, self.token_url, self.client_id
        );
        format!("{CALLBACK_PATH}/{}", &pkce_challenge(&binding)[..22])
    }

    pub(super) fn registration_uri(&self) -> String {
        format!("http://127.0.0.1{}", self.callback_path())
    }

    async fn exchange(&self, redirect: &Url, code: &str, verifier: &str) -> Result<Token, String> {
        let token_url = crate::mcp::endpoint(&self.token_url)?;
        let client = crate::mcp::public_client(&token_url).await?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect.as_str()),
            ("client_id", &self.client_id),
            ("code_verifier", verifier),
        ];
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret));
        }
        let mut response = client
            .post(token_url)
            .form(&form)
            .send()
            .await
            .map_err(|_| "Не удалось выполнить HTTPS-запрос токена OAuth")?;
        if !response.status().is_success() {
            return Err(format!(
                "Сервер OAuth вернул HTTP {}",
                response.status().as_u16()
            ));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Не удалось прочитать ответ OAuth")?
        {
            if chunk.len() > MAX_REPLY - body.len() {
                return Err("Ответ OAuth превышает 64 КиБ".into());
            }
            body.extend_from_slice(&chunk);
        }
        let token: Token = serde_json::from_slice(&body).map_err(|_| "Некорректный ответ OAuth")?;
        if !token.token_type.eq_ignore_ascii_case("bearer")
            || token.access_token.is_empty()
            || !token
                .access_token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
            || token.expires_in == Some(0)
        {
            return Err("Сервер OAuth не вернул действующий Bearer-токен".into());
        }
        Ok(token)
    }
}

#[derive(Deserialize)]
pub(super) struct Token {
    pub access_token: String,
    pub expires_in: Option<u64>,
    token_type: String,
}

fn required<'a>(value: Option<&'a str>, error: &str) -> Result<&'a str, String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error.into())
}

fn optional(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn random_value() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Не удалось создать случайный параметр OAuth")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

async fn wait_for_code(
    listener: TcpListener,
    redirect: &Url,
    state: &str,
) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| "Не удалось принять ответ OAuth")?;
        let code = timeout(
            Duration::from_secs(2),
            read_callback(&mut stream, redirect, state),
        )
        .await
        .ok()
        .flatten();
        let status = if code.is_some() {
            "200 OK"
        } else {
            "400 Bad Request"
        };
        let body = if code.is_some() {
            "OAuth callback received. Return to Giga Harness."
        } else {
            "Invalid OAuth callback."
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nContent-Type: text/plain; charset=utf-8\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = timeout(
            Duration::from_secs(1),
            stream.write_all(response.as_bytes()),
        )
        .await;
        if let Some(code) = code {
            return Ok(code);
        }
    }
}

async fn read_callback(stream: &mut TcpStream, redirect: &Url, state: &str) -> Option<String> {
    use tokio::io::AsyncReadExt;
    let mut reader = BufReader::new(stream.take(16 * 1024));
    let mut line = String::new();
    reader.read_line(&mut line).await.ok()?;
    let code = callback_code(line.strip_suffix("\r\n")?, redirect, state)?;
    let authority = format!("127.0.0.1:{}", redirect.port()?);
    let mut seen_host = false;
    loop {
        line.clear();
        reader.read_line(&mut line).await.ok()?;
        let header = line.strip_suffix("\r\n")?;
        if header.is_empty() {
            return seen_host.then_some(code);
        }
        let (name, value) = header.split_once(':')?;
        if name.eq_ignore_ascii_case("host") {
            if seen_host || value.trim() != authority {
                return None;
            }
            seen_host = true;
        }
    }
}

fn callback_code(line: &str, redirect: &Url, state: &str) -> Option<String> {
    let mut parts = line.split_ascii_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let (path, query) = parts.next()?.split_once('?')?;
    if path != redirect.path()
        || query.contains('#')
        || !matches!(parts.next()?, "HTTP/1.0" | "HTTP/1.1")
        || parts.next().is_some()
    {
        return None;
    }
    let mut callback = redirect.clone();
    callback.set_query(Some(query));
    let mut returned_state = None;
    let mut returned_code = None;
    for (name, value) in callback.query_pairs() {
        match name.as_ref() {
            "state" if returned_state.is_none() => returned_state = Some(value),
            "code" if returned_code.is_none() => returned_code = Some(value),
            "state" | "code" | "error" => return None,
            _ => {}
        }
    }
    if !bool::from(returned_state?.as_bytes().ct_eq(state.as_bytes())) {
        return None;
    }
    let code = returned_code?;
    (!code.is_empty() && code.len() <= 4096 && !code.contains(char::is_control))
        .then(|| code.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_requires_exact_path_and_one_matching_state_and_code() {
        let redirect = Url::parse("http://127.0.0.1:53213/oauth/callback").unwrap();
        let code = |target| callback_code(&format!("GET {target} HTTP/1.1"), &redirect, "pending");
        assert_eq!(
            code("/oauth/callback?state=pending&code=sample%2Bcode").as_deref(),
            Some("sample+code")
        );
        for invalid in [
            "/oauth/callback?code=sample",
            "/oauth/callback?state=wrong&code=sample",
            "/oauth/callback?state=pending&state=wrong&code=sample",
            "/oauth/callback?state=pending&code=one&code=two",
            "/oauth/callback?state=pending&error=access_denied&code=sample",
            "/oauth/callback?state=pending&code=",
            "//example.com/oauth/callback?state=pending&code=sample",
            "/another?state=pending&code=sample",
        ] {
            assert!(code(invalid).is_none());
        }
    }
    #[test]
    fn computes_the_rfc7636_s256_challenge() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[tokio::test]
    async fn loopback_rejects_another_session_and_stops_after_first_valid_callback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let redirect = Url::parse(&format!("http://{address}{CALLBACK_PATH}")).unwrap();
        let server =
            tokio::spawn(async move { wait_for_code(listener, &redirect, "pending").await });
        for (host, state, status) in [
            ("other".to_owned(), "pending", "400"),
            (address.to_string(), "other", "400"),
            (address.to_string(), "pending", "200"),
        ] {
            use tokio::io::AsyncReadExt;
            let mut socket = TcpStream::connect(address).await.unwrap();
            let request = format!(
                "GET {CALLBACK_PATH}?state={state}&code=once HTTP/1.1\r\nHost: {host}\r\n\r\n"
            );
            socket.write_all(request.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            socket.read_to_end(&mut response).await.unwrap();
            assert!(String::from_utf8_lossy(&response).starts_with(&format!("HTTP/1.1 {status} ")));
        }
        assert_eq!(server.await.unwrap().unwrap(), "once");
        assert!(TcpStream::connect(address).await.is_err());
    }
}
