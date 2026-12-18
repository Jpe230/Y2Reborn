//! Spotify OAuth 2.0 + PKCE credential storage, refresh, and LAN setup portal.
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_RETURN: &str = "https://jpe230.github.io/Y2Reborn/callback/";
const CURL: &str = "/usr/bin/curl";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
const REFRESH_MARGIN_SECS: u64 = 90;
pub const PORTAL_PORT: u16 = 8989;

const SCOPES: &str = "user-read-private user-library-read user-read-playback-state \
                      user-modify-playback-state user-read-recently-played \
                      user-follow-read user-top-read playlist-read-private \
                      playlist-read-collaborative";

/// Persisted Spotify credentials stored with mode 0600 in `/data/reborn/state`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredAuth {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub return_page: String,
    #[serde(default)]
    pub soloist_api_key: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub expires_at_s: u64,
    #[serde(default)]
    pub account_name: String,
    #[serde(default)]
    pub device_name: String,
}

impl StoredAuth {
    pub fn has_web_tokens(&self) -> bool {
        !self.access_token.is_empty() && !self.refresh_token.is_empty()
    }

    pub fn needs_refresh(&self) -> bool {
        let now = now_epoch_s();
        self.access_token.is_empty() || now.saturating_add(REFRESH_MARGIN_SECS) >= self.expires_at_s
    }

    pub fn load(path: &Path) -> Self {
        let mut auth = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Self>(&b).ok())
            .filter(|a| a.schema == 1)
            .unwrap_or_default();
        if auth.device_name.is_empty() {
            auth.device_name = "Y2Reborn".into();
        }
        auth
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut copy = self.clone();
        copy.schema = 1;
        if copy.device_name.is_empty() {
            copy.device_name = "Y2Reborn".into();
        }
        let bytes = serde_json::to_vec_pretty(&copy).map_err(io::Error::other)?;
        reborn_core::atomic_write(path, &bytes)?;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        Ok(())
    }

    pub fn clear_tokens(&mut self) {
        self.access_token.clear();
        self.refresh_token.clear();
        self.expires_at_s = 0;
        self.account_name.clear();
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: u64,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

/// Refresh an expired Web API access token using the stored refresh token.
pub fn refresh_token(auth: &mut StoredAuth, save_path: &Path) -> Result<(), String> {
    if auth.refresh_token.is_empty() || auth.client_id.is_empty() {
        return Err("Spotify account not signed in".into());
    }
    let body = format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}",
        url_encode(&auth.refresh_token),
        url_encode(&auth.client_id),
    );
    let resp = post_token_form(&body)?;
    if let Some(err) = resp.error {
        let desc = resp.error_description.unwrap_or_default();
        return Err(format!("token refresh failed: {err} {desc}"));
    }
    if resp.access_token.is_empty() {
        return Err("token refresh returned empty access token".into());
    }
    auth.access_token = resp.access_token;
    if let Some(rt) = resp.refresh_token {
        if !rt.is_empty() {
            auth.refresh_token = rt;
        }
    }
    auth.expires_at_s = now_epoch_s().saturating_add(resp.expires_in.max(60));
    let _ = auth.save(save_path);
    Ok(())
}

/// Exchange an OAuth 2.0 + PKCE authorization code for access and refresh tokens.
fn exchange_code(
    auth: &mut StoredAuth,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<(), String> {
    let body = format!(
        "grant_type=authorization_code&code={}&redirect_uri={}&client_id={}&code_verifier={}",
        url_encode(code),
        url_encode(redirect_uri),
        url_encode(&auth.client_id),
        url_encode(verifier),
    );
    let resp = post_token_form(&body)?;
    if let Some(err) = resp.error {
        let desc = resp.error_description.unwrap_or_default();
        return Err(format!("authorization failed: {err} {desc}"));
    }
    if resp.access_token.is_empty() {
        return Err("authorization returned empty token".into());
    }
    auth.access_token = resp.access_token;
    if let Some(rt) = resp.refresh_token {
        auth.refresh_token = rt;
    }
    auth.expires_at_s = now_epoch_s().saturating_add(resp.expires_in.max(60));
    if !auth.has_web_tokens() {
        return Err("Missing Spotify refresh token".into());
    }
    Ok(())
}

fn post_token_form(form_body: &str) -> Result<TokenResponse, String> {
    let curl = std::env::var("REBORN_CURL").unwrap_or_else(|_| CURL.into());
    let mut child = Command::new(curl)
        .args([
            "-sS",
            "--max-time",
            "15",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/x-www-form-urlencoded",
            "--data-binary",
            "@-",
            TOKEN_URL,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("curl failed: {e}"))?;
    let sent = child
        .stdin
        .take()
        .is_some_and(|mut input| input.write_all(form_body.as_bytes()).is_ok());
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl failed: {e}"))?;
    if !sent || !out.status.success() {
        return Err("Could not reach Spotify".into());
    }
    serde_json::from_slice::<TokenResponse>(&out.stdout)
        .map_err(|e| format!("invalid token response: {e}"))
}

/// Outcome delivered by the temporary LAN setup HTTP server.
#[derive(Debug, Clone)]
pub enum PortalEvent {
    AuthUpdated(StoredAuth),
    EngineInstalled,
    Failed(String),
}

/// Lightweight temporary HTTP server on port 8989 for browser-based OAuth PKCE setup.
pub struct AuthPortal {
    stop: Arc<AtomicBool>,
    pub events: Receiver<PortalEvent>,
    pub port: u16,
    pub url: String,
    thread: Option<JoinHandle<()>>,
}

struct PortalWorker {
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    tx: SyncSender<PortalEvent>,
    save_path: PathBuf,
    auth: StoredAuth,
    pending: Option<(String, String)>,
    verifier: String,
    state: String,
    redirect_uri: String,
    url: String,
    path: String,
}

impl AuthPortal {
    pub fn start(
        bind_port: u16,
        host_hint: &str,
        auth: StoredAuth,
        save_path: PathBuf,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("0.0.0.0", bind_port))
            .map_err(|e| format!("auth portal bind failed: {e}"))?;
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(bind_port);
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("auth portal nonblocking: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, events) = sync_channel(8);
        let path = format!("/{}/", random_urlsafe(24)?);
        let url = format!("http://{host_hint}:{port}{path}");
        let worker = PortalWorker {
            listener,
            stop: Arc::clone(&stop),
            tx,
            save_path,
            auth,
            pending: None,
            verifier: String::new(),
            state: String::new(),
            redirect_uri: String::new(),
            path,
            url: url.clone(),
        };
        let thread = thread::Builder::new()
            .name("spotify-auth-portal".into())
            .spawn(move || worker.run())
            .map_err(|e| format!("spawn auth portal: {e}"))?;
        Ok(Self {
            stop,
            events,
            url,
            port,
            thread: Some(thread),
        })
    }

    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Cancellation must not block playback while a network request finishes.
        if let Some(handle) = self.thread.take().filter(|h| h.is_finished()) {
            let _ = handle.join();
        }
    }
}

impl Drop for AuthPortal {
    fn drop(&mut self) {
        self.stop();
    }
}

impl PortalWorker {
    fn run(mut self) {
        let started = std::time::Instant::now();
        while !self.stop.load(Ordering::Acquire) {
            if started.elapsed() >= Duration::from_secs(600) {
                break;
            }
            match self.listener.accept() {
                Ok((stream, _)) => self.handle_http(stream),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    }

    fn handle_http(&mut self, mut stream: TcpStream) {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let Ok(cloned) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(cloned.take(24576));
        let mut req_line = String::new();
        if reader.read_line(&mut req_line).is_err() {
            return;
        }
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("/");

        let legacy =
            target.starts_with("/login?") && self.redirect_uri.starts_with("http://127.0.0.1:");
        let route = target.strip_prefix(&self.path);
        if route.is_none() && !legacy {
            send_html(&mut stream, "Scan the sign-in code on your Y2.");
            return;
        }
        let upload = method == "POST" && route == Some("install");
        let mut upload_type = false;
        let mut content_len: usize = 0;
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line == "\r\n" || line == "\n" => break,
                Ok(_) => {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        } else if k.trim().eq_ignore_ascii_case("content-type") {
                            upload_type = v.trim() == "application/octet-stream";
                        }
                    }
                }
            }
        }

        if upload {
            if !upload_type || !(1..=super::installer::MAX_UPLOAD).contains(&content_len) {
                send_html(&mut stream, "Choose an official ARM32 archive up to 24 MB.");
                return;
            }
            reader.get_mut().set_limit(content_len as u64);
            match super::installer::install(&mut reader, content_len, &self.save_path, &self.stop) {
                Ok(()) => {
                    let _ = self.tx.try_send(PortalEvent::EngineInstalled);
                    send_html(&mut stream, "installed");
                }
                Err(e) if e.kind() == io::ErrorKind::InvalidData => send_html(
                    &mut stream,
                    "Unrecognized build. Check ARM32 or update the player.",
                ),
                Err(_) => send_html(&mut stream, "Check storage and Wi-Fi, then retry."),
            }
            return;
        }
        if content_len > 8192 {
            return;
        }
        if method == "POST" && route == Some("configure") {
            let mut body = vec![0; content_len];
            if reader.read_exact(&mut body).is_err() {
                return;
            }
            if self
                .configure(&mut stream, &String::from_utf8_lossy(&body))
                .is_err()
            {
                result_page(
                    &mut stream,
                    "Check your settings",
                    "Check the client ID, Soloist API key and registered return page.",
                    true,
                );
            }
            return;
        }
        if method == "POST" && route == Some("callback") {
            let mut body = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body);
            let form = String::from_utf8_lossy(&body);
            let mut callback_url = String::new();
            for (k, v) in parse_query(&form) {
                if k == "callback_url" {
                    callback_url = v;
                }
            }
            let query = callback_url
                .split_once('?')
                .map_or(callback_url.as_str(), |(_, q)| q);
            self.finish_oauth(&mut stream, query);
            return;
        }

        if method == "GET" && legacy {
            let query = target.split_once('?').map_or("", |(_, q)| q);
            self.finish_oauth(&mut stream, query);
            return;
        }

        let saved =
            return_page(&self.auth.return_page).unwrap_or_else(|| DEFAULT_RETURN.to_owned());
        let installed = super::soloist::resolve_soloist_binary(Some(&super::installer::binary(
            &self.save_path,
        )))
        .is_some();
        let html = template(
            "Set up Spotify",
            "Keep your Y2 awake and on the same trusted Wi-Fi as this phone.",
        )
        .replace("@@INSTALLED@@", if installed { "yes" } else { "no" })
        .replace("@@DEFAULT@@", DEFAULT_RETURN)
        .replace("@@RETRY@@", "hidden")
        .replace("@@URI@@", &saved)
        .replace("@@LOOP@@", &self.loopback())
        .replace(
            "@@CLIENT@@",
            if self.auth.client_id.is_empty() {
                "required"
            } else {
                r#"placeholder="Saved on player""#
            },
        )
        .replace(
            "@@KEY@@",
            if self.auth.soloist_api_key.is_empty() {
                "required"
            } else {
                r#"placeholder="Saved on player""#
            },
        );
        send_html(&mut stream, &html);
    }
    fn loopback(&self) -> String {
        format!(
            "http://127.0.0.1:{}/login",
            self.listener.local_addr().map_or(PORTAL_PORT, |a| a.port())
        )
    }
    fn configure(&mut self, stream: &mut TcpStream, form: &str) -> Result<(), String> {
        let mut uri = DEFAULT_RETURN.to_owned();
        let mut quick = false;
        let mut manual = false;
        let mut client = self.auth.client_id.clone();
        let mut key = self.auth.soloist_api_key.clone();
        for (k, v) in parse_query(form) {
            let input = v.trim();
            match k.as_str() {
                "client_id" if !input.is_empty() => client = input.to_owned(),
                "soloist_api_key" if !input.is_empty() => key = input.to_owned(),
                "redirect_uri" => uri = v,
                "manual" => manual = input == "1",
                "quick" => quick = input == "1",
                _ => {}
            }
        }
        if (!quick && (client.is_empty() || !client.bytes().all(|b| b.is_ascii_alphanumeric())))
            || key.is_empty()
            || key.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err("Missing or invalid owner credentials".into());
        }
        if quick {
            // A previous, cancelled OAuth attempt must never replace saved library credentials.
            let mut next = StoredAuth::load(&self.save_path);
            next.soloist_api_key = key;
            next.save(&self.save_path).map_err(|e| e.to_string())?;
            result_page(
                stream,
                "Ready to pair",
                "Select Y2Reborn in Spotify. Reopen setup to add library browsing.",
                false,
            );
            let _ = self.tx.try_send(PortalEvent::AuthUpdated(next));
            self.stop.store(true, Ordering::Release);
            return Ok(());
        }
        let redirect = if manual {
            self.loopback()
        } else {
            return_page(&uri).ok_or("invalid return page")?
        };
        self.pending = Some((client.clone(), key));
        self.verifier = random_urlsafe(48)?;
        self.state = random_urlsafe(24)?;
        self.redirect_uri = redirect;
        let auth = build_authorize_url(&client, &self.redirect_uri, &self.state, &self.verifier);
        if manual {
            send_redirect(stream, &auth);
        } else {
            let start = format!(
                "{}#player={}&authorize={}",
                self.redirect_uri,
                url_encode(&self.url),
                url_encode(&auth)
            );
            send_redirect(stream, &start);
        }
        Ok(())
    }

    fn finish_oauth(&mut self, stream: &mut TcpStream, query: &str) {
        let mut code = String::new();
        let mut st = String::new();
        let mut err = String::new();
        for (k, v) in parse_query(query) {
            match k.as_str() {
                "code" => code = v,
                "state" => st = v,
                "error" => err = v,
                _ => {}
            }
        }
        if self.state.is_empty() || st != self.state || (code.is_empty() && err.is_empty()) {
            result_page(
                stream,
                "Scan again",
                "This approval does not match the current sign-in.",
                true,
            );
            return;
        }
        self.state.clear();
        let Some((client, key)) = self.pending.take() else {
            return;
        };
        if !err.is_empty() {
            result_page(
                stream,
                "Sign-in cancelled",
                "Your Spotify account is unchanged.",
                true,
            );
            return;
        }
        let mut next = self.auth.clone();
        next.client_id = client;
        next.soloist_api_key = key;
        next.clear_tokens();
        if self.redirect_uri.starts_with("https://") {
            next.return_page = self.redirect_uri.clone();
        }
        match exchange_code(&mut next, &code, &self.verifier, &self.redirect_uri).and_then(|()| {
            if self.stop.load(Ordering::Acquire) {
                return Err("Sign-in closed".into());
            }
            next.save(&self.save_path).map_err(|e| e.to_string())
        }) {
            Ok(()) => {
                result_page(
                    stream,
                    "You’re connected",
                    "Library connected. Select your Y2 in Spotify’s device picker.",
                    false,
                );
                let _ = self.tx.try_send(PortalEvent::AuthUpdated(next));
                self.stop.store(true, Ordering::Release);
            }
            Err(_) => {
                let _ = self
                    .tx
                    .try_send(PortalEvent::Failed("Please try again".into()));
                result_page(
                    stream,
                    "Couldn’t connect",
                    "Check Wi-Fi and your registered return address, then try again.",
                    true,
                );
            }
        }
    }
}

fn template(title: &str, text: &str) -> String {
    include_str!("signin.html")
        .replace("@@TITLE@@", title)
        .replace("@@TEXT@@", text)
}
fn result_page(stream: &mut TcpStream, title: &str, text: &str, retry: bool) {
    let mut html = template(title, text);
    if let (Some(a), Some(b)) = (html.find("<section"), html.find("</section>")) {
        html.replace_range(a..b + 10, "");
    }
    send_html(
        stream,
        &html.replace("@@RETRY@@", if retry { "" } else { "hidden" }),
    );
}

// Preserve the case of project paths. Never accept credentials, queries or fragments.
fn return_page(input: &str) -> Option<String> {
    let raw = input.trim();
    let address = raw.strip_prefix("https://").unwrap_or(raw);
    let (domain, path) = address.split_once('/').unwrap_or((address, ""));
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.len() > 256
        || (!path.is_empty()
            && (!raw.starts_with("https://")
                || path.split('/').any(|part| {
                    part.is_empty()
                        || matches!(part, "." | "..")
                        || !part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
                })))
    {
        return None;
    }
    let host = domain.to_ascii_lowercase();
    if host.len() > 253
        || !host.contains('.')
        || !host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    Some(if path.is_empty() {
        format!("https://{host}/")
    } else {
        format!("https://{host}/{path}/")
    })
}

/// Build the Spotify OAuth 2.0 + PKCE (S256) authorization URL.
pub fn build_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    verifier: &str,
) -> String {
    let challenge = pkce_s256_challenge(verifier);
    format!(
        "{AUTHORIZE_URL}?response_type=code&client_id={}&scope={}&redirect_uri={}\
         &state={}&code_challenge_method=S256&code_challenge={}",
        url_encode(client_id),
        url_encode(SCOPES),
        url_encode(redirect_uri),
        url_encode(state),
        url_encode(&challenge),
    )
}

/// Compute `BASE64URL-NOPAD(SHA256(verifier))` per RFC 7636.
pub fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = sha256(verifier.as_bytes());
    base64url_nopad(&digest)
}

fn send_html(stream: &mut TcpStream, body: &str) {
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\n\
         X-Frame-Options: DENY\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn send_redirect(stream: &mut TcpStream, location: &str) {
    let resp = format!(
        "HTTP/1.1 303 See Other\r\nLocation: {location}\r\nContent-Length: 0\r\n\
         Referrer-Policy: no-referrer\r\nCache-Control: no-store\r\n\
         X-Frame-Options: DENY\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn now_epoch_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_urlsafe(len: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; len];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| "Cannot create a secure sign-in session".to_owned())?;
    Ok(base64url_nopad(&bytes)[..len].to_owned())
}

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (url_decode(k), url_decode(v)),
            None => (url_decode(p), String::new()),
        })
        .collect()
}

fn base64url_nopad(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        }
    }
    out
}

/// Pure-Rust SHA-256 (FIPS 180-4) for PKCE S256 without extra crate dependencies.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, c) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*c);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        let vals = [a, b, c, d, e, f, g, hh];
        for (slot, v) in h.iter_mut().zip(vals) {
            *slot = slot.wrapping_add(v);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_s256_challenge(verifier), expected);
    }

    #[test]
    fn stored_auth_roundtrips_with_private_permissions() {
        let path =
            std::env::temp_dir().join(format!("y2_spotify_auth_{}.json", std::process::id()));
        let auth = StoredAuth {
            schema: 1,
            client_id: "abc".into(),
            return_page: String::new(),
            soloist_api_key: "key".into(),
            access_token: "tok".into(),
            refresh_token: "ref".into(),
            expires_at_s: 9999,
            account_name: "Alice".into(),
            device_name: "Y2Reborn".into(),
        };
        auth.save(&path).expect("save");
        let loaded = StoredAuth::load(&path);
        assert_eq!(loaded.account_name, "Alice");
        assert!(loaded.has_web_tokens());
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod portal_tests {
    use super::*;
    #[test]
    fn connect_only_upload_and_pair_without_oauth() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(random_urlsafe(24)?);
        std::fs::create_dir(&root)?;
        let path = root.join("auth.json");
        let portal = AuthPortal::start(0, "127.0.0.1", StoredAuth::default(), path.clone())?;
        let route = portal.url.split('/').nth(3).unwrap();
        let post = |endpoint: &str, body: &[u8]| -> io::Result<String> {
            let mut stream = TcpStream::connect(("127.0.0.1", portal.port))?;
            write!(
                stream,
                "POST /{route}/{endpoint} HTTP/1.1\r\n\
                 Content-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )?;
            stream.write_all(body)?;
            let mut result = String::new();
            stream.read_to_string(&mut result)?;
            Ok(result)
        };
        assert!(post("install", b"junk")?.contains("Unrecognized build"));
        if let Some(file) = std::env::var_os("Y2_TEST_SOLOIST_ARCHIVE") {
            assert!(post("install", &std::fs::read(file)?)?.ends_with("installed"));
        }
        assert!(!path.exists());
        let reply = post("configure", b"quick=1&soloist_api_key=demo-key")?;
        assert!(reply.contains("Ready to pair") && !reply.contains("demo-key"));
        let saved = StoredAuth::load(&path);
        assert_eq!(saved.soloist_api_key, "demo-key");
        assert!(!saved.has_web_tokens());
        drop(portal);
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn spotify_blank_owner_both_paths_require_personal_credentials() -> Result<(), String> {
        let path = std::env::temp_dir().join(random_urlsafe(24)?);
        for mode in ["manual=1", "redirect_uri=example.pages.dev"] {
            let portal = AuthPortal::start(0, "127.0.0.1", StoredAuth::default(), path.clone())?;
            let route = portal.url.split('/').nth(3).ok_or("route")?;
            for extra in [
                "",
                "&client_id=test",
                "&soloist_api_key=placeholder",
                "&client_id=test&soloist_api_key=placeholder",
            ] {
                let mut stream =
                    TcpStream::connect(("127.0.0.1", portal.port)).map_err(|e| e.to_string())?;
                let body = format!("{mode}{extra}");
                let header = format!(
                    "POST /{route}/configure HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                stream
                    .write_all(format!("{header}{body}").as_bytes())
                    .map_err(|e| e.to_string())?;
                let mut page = String::new();
                stream
                    .read_to_string(&mut page)
                    .map_err(|e| e.to_string())?;
                assert_eq!(
                    page.starts_with("HTTP/1.1 303"),
                    extra.matches('&').count() == 2
                );
                assert!(!page.contains("soloist_api_key=placeholder"));
            }
        }
        assert!(!path.exists());
        Ok(())
    }
    #[test]
    fn spotify_qr_portal_stages_changes_until_approval() -> Result<(), String> {
        let path = std::env::temp_dir().join(random_urlsafe(24)?);
        let portal = AuthPortal::start(
            0,
            "127.0.0.1",
            StoredAuth {
                client_id: "demo".into(),
                soloist_api_key: "dummy-key".into(),
                ..Default::default()
            },
            path.clone(),
        )?;
        let route = portal.url.split('/').nth(3).ok_or("route")?;
        let request = |endpoint: &str, body: &str| -> Result<String, String> {
            let mut stream =
                TcpStream::connect(("127.0.0.1", portal.port)).map_err(|e| e.to_string())?;
            let method = if body.is_empty() { "GET" } else { "POST" };
            write!(
                stream,
                "{method} /{route}/{endpoint} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .map_err(|e| e.to_string())?;
            let mut result = String::new();
            stream
                .read_to_string(&mut result)
                .map_err(|e| e.to_string())?;
            Ok(result)
        };
        let page = request("", "")?;
        assert!(
            page.contains("Continue with Spotify")
                && !page.contains("dummy-key")
                && !page.contains("@@")
        );
        assert!(page.contains(DEFAULT_RETURN));
        let default = request("configure", "client_id=demo")?;
        assert!(default.contains(&format!("Location: {DEFAULT_RETURN}#player=")));
        assert!(!default.contains("dummy-key"));
        assert_eq!(
            return_page("https://EXAMPLE.test/MyProject/SignIn").as_deref(),
            Some("https://example.test/MyProject/SignIn/")
        );
        let start = request("configure", "redirect_uri=example.pages.dev")?;
        assert!(start.contains("Location: https://example.pages.dev/#player="));
        assert!(start.contains("code_challenge_method%3DS256"));
        assert!(
            request("callback", "callback_url=code%3Dtest%26state%3Dwrong")?.contains("Scan again")
        );
        assert!(!path.exists());
        let manual = request(
            "configure",
            "manual=1&client_id=changed&soloist_api_key=another-key",
        )?;
        assert!(manual.contains("127.0.0.1") && manual.contains("client_id=changed"));
        assert!(!manual.contains("another-key"));
        assert!(!request("", "")?.contains("another-key"));
        for bad in [
            "http://example.test",
            "example.test/path",
            "https://host.test/../evil",
            "https://host.test/bad?x=1",
            "https://host.test//other",
            "https://host.test/%2e%2e",
            "user@evil.test",
            "x.test?bad",
            "x.test#bad",
        ] {
            assert!(return_page(bad).is_none());
        }
        Ok(())
    }
}
