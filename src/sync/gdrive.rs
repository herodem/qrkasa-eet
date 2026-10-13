//! Google Drive as the shared storage: the app's hidden folder (`appDataFolder`) in the
//! user's own Drive, reached with the `drive.appdata` permission – the app sees only its own
//! files there, nothing else of the user's Drive.
//!
//! Sign-in is OAuth 2.0 with PKCE. On desktop the system browser opens Google's sign-in page
//! and Google redirects back to a one-off local address (`http://127.0.0.1:<port>`) the app
//! listens on. The result is a refresh token, kept in the system's secure store; every run
//! exchanges it for a short-lived access token.
//!
//! On Android Google Play services do the sign-in (account picker, consent) and hand out the
//! access token for every run (`android::drive_token`); there is no refresh token, the stored
//! "token" only marks that the user signed in.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
use sha2::{Digest, Sha256};

use super::{RemoteFile, SyncBackend, SyncError};

/// OAuth client of the desktop app (Google Cloud project "QR Kasa EET"). For installed apps
/// Google treats the secret as public; the user's consent is what protects the data.
#[cfg_attr(target_os = "android", allow(dead_code))]
const DESKTOP_CLIENT_ID: &str = "1068131387703-akst2dgepcq3cv4s1ejed3qnm5hn8pea.apps.googleusercontent.com";
#[cfg_attr(target_os = "android", allow(dead_code))]
const DESKTOP_CLIENT_SECRET: &str = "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";
/// Android clients (debug and release key), used by the Android sign-in.
#[allow(dead_code)]
pub const ANDROID_CLIENT_IDS: [&str; 2] = [
    "1068131387703-4fb6iovibp1bu5f5c0pk846ne2er6g3d.apps.googleusercontent.com",
    "1068131387703-6a0o9a11rlmosh3vnnk8ef2cjmuiaav1.apps.googleusercontent.com",
];

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
#[cfg_attr(target_os = "android", allow(dead_code))]
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
const SCOPE: &str = "https://www.googleapis.com/auth/drive.appdata";
const API: &str = "https://www.googleapis.com/drive/v3";
const UPLOAD_API: &str = "https://www.googleapis.com/upload/drive/v3";
const FILE_FIELDS: &str = "id,name,md5Checksum,appProperties";

pub struct GoogleDrive {
    agent: ureq::Agent,
    token: String,
}

impl GoogleDrive {
    /// Connects with a stored refresh token.
    #[cfg(not(target_os = "android"))]
    pub fn connect(refresh_token: &str) -> Result<GoogleDrive, SyncError> {
        let agent = agent();
        let res = agent.post(TOKEN_URL).send_form(&[
            ("client_id", DESKTOP_CLIENT_ID),
            ("client_secret", DESKTOP_CLIENT_SECRET),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
        ]);
        let v = json_response(res)?;
        let token = v["access_token"].as_str().ok_or_else(|| SyncError::Other("no access token".into()))?;
        Ok(GoogleDrive { agent, token: token.to_string() })
    }

    /// Android: the access token comes from Google Play services (no refresh token).
    #[cfg(target_os = "android")]
    pub fn connect(_signed_in: &str) -> Result<GoogleDrive, SyncError> {
        let token = crate::android::drive_token(false)
            .map_err(|e| if e == "consent" { SyncError::Auth(e) } else { SyncError::Other(e) })?;
        Ok(GoogleDrive { agent: agent(), token })
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

impl SyncBackend for GoogleDrive {
    fn list(&mut self) -> Result<Vec<RemoteFile>, SyncError> {
        let url = format!("{API}/files?spaces=appDataFolder&pageSize=1000&fields=files({FILE_FIELDS})");
        let v = json_response(self.agent.get(&url).set("Authorization", &self.auth()).call())?;
        Ok(v["files"].as_array().map(|a| a.iter().map(remote_file).collect()).unwrap_or_default())
    }

    fn upload(
        &mut self,
        existing: Option<&str>,
        name: &str,
        props: &HashMap<String, String>,
        data: &[u8],
    ) -> Result<RemoteFile, SyncError> {
        let (method, url, meta) = match existing {
            None => (
                "POST",
                format!("{UPLOAD_API}/files?uploadType=multipart&fields={FILE_FIELDS}"),
                json!({ "name": name, "parents": ["appDataFolder"], "appProperties": props }),
            ),
            Some(id) => (
                "PATCH",
                format!("{UPLOAD_API}/files/{id}?uploadType=multipart&fields={FILE_FIELDS}"),
                json!({ "appProperties": props }),
            ),
        };
        let boundary = "qrkasa-eet-part-boundary";
        let mut body = Vec::with_capacity(data.len() + 512);
        let _ = write!(
            body,
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n\
             --{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n"
        );
        body.extend_from_slice(data);
        let _ = write!(body, "\r\n--{boundary}--\r\n");
        let res = self
            .agent
            .request(method, &url)
            .set("Authorization", &self.auth())
            .set("Content-Type", &format!("multipart/related; boundary={boundary}"))
            .send_bytes(&body);
        Ok(remote_file(&json_response(res)?))
    }

    fn download(&mut self, id: &str) -> Result<Vec<u8>, SyncError> {
        let url = format!("{API}/files/{id}?alt=media");
        let res = self.agent.get(&url).set("Authorization", &self.auth()).call().map_err(http_error)?;
        let mut data = Vec::new();
        res.into_reader().read_to_end(&mut data).map_err(|e| SyncError::Other(e.to_string()))?;
        Ok(data)
    }

    fn delete(&mut self, id: &str) -> Result<(), SyncError> {
        let url = format!("{API}/files/{id}");
        self.agent.delete(&url).set("Authorization", &self.auth()).call().map_err(http_error)?;
        Ok(())
    }

    fn set_props(&mut self, id: &str, props: &HashMap<String, String>) -> Result<(), SyncError> {
        let url = format!("{API}/files/{id}?fields=id");
        let body = json!({ "appProperties": props }).to_string();
        let res = self
            .agent
            .request("PATCH", &url)
            .set("Authorization", &self.auth())
            .set("Content-Type", "application/json; charset=UTF-8")
            .send_string(&body);
        json_response(res).map(|_| ())
    }

    fn account(&mut self) -> Option<String> {
        let url = format!("{API}/about?fields=user(emailAddress)");
        let v = json_response(self.agent.get(&url).set("Authorization", &self.auth()).call()).ok()?;
        v["user"]["emailAddress"].as_str().map(str::to_string)
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout(Duration::from_secs(120)).build()
}

fn remote_file(v: &Value) -> RemoteFile {
    let props = v["appProperties"]
        .as_object()
        .map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    RemoteFile {
        id: v["id"].as_str().unwrap_or_default().to_string(),
        name: v["name"].as_str().unwrap_or_default().to_string(),
        md5: v["md5Checksum"].as_str().map(str::to_string),
        props,
    }
}

fn json_response(res: Result<ureq::Response, ureq::Error>) -> Result<Value, SyncError> {
    let res = res.map_err(http_error)?;
    let text = res.into_string().map_err(|e| SyncError::Other(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| SyncError::Other(e.to_string()))
}

/// 400/401 with `invalid_grant` or an unauthorised call mean: sign in again.
fn http_error(e: ureq::Error) -> SyncError {
    match e {
        ureq::Error::Status(code, res) => {
            let text = res.into_string().unwrap_or_default();
            if code == 401 || text.contains("invalid_grant") {
                SyncError::Auth(format!("{code}: {text}"))
            } else {
                SyncError::Other(format!("{code}: {}", text.chars().take(300).collect::<String>()))
            }
        }
        ureq::Error::Transport(t) => SyncError::Other(t.to_string()),
    }
}

// ---------------------------------------------------------------- sign-in (desktop)

/// Signs in through the system browser and returns the refresh token. Blocks until the
/// user finishes (or 5 minutes pass) – run it on a background thread.
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
pub fn sign_in() -> Result<String, SyncError> {
    use std::net::TcpListener;
    use std::time::Instant;

    let other = |e: std::io::Error| SyncError::Other(e.to_string());
    let listener = TcpListener::bind("127.0.0.1:0").map_err(other)?;
    let redirect = format!("http://127.0.0.1:{}", listener.local_addr().map_err(other)?.port());
    let verifier = random_string(48);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_string(16);
    let url = format!(
        "{AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={challenge}\
         &code_challenge_method=S256&state={state}&access_type=offline&prompt=consent",
        encode(DESKTOP_CLIENT_ID),
        encode(&redirect),
        encode(SCOPE),
    );
    open_browser(&url).map_err(other)?;

    // wait for Google's redirect with the code
    listener.set_nonblocking(true).map_err(other)?;
    let started = Instant::now();
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if started.elapsed() > Duration::from_secs(300) {
                    return Err(SyncError::Other("sign-in timed out".into()));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(other(e)),
        }
    };
    stream.set_nonblocking(false).map_err(other)?;
    stream.set_read_timeout(Some(Duration::from_secs(10))).map_err(other)?;
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).map_err(other)?;
    let request = String::from_utf8_lossy(&buf[..n]).to_string();
    let path = request.split_whitespace().nth(1).unwrap_or("");
    let query: HashMap<String, String> = path
        .split_once('?')
        .map(|(_, q)| q.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.into(), decode(v))).collect())
        .unwrap_or_default();
    let ok = query.get("state") == Some(&state) && query.contains_key("code");
    let page = if ok {
        "<h2>QR Kasa EET</h2><p>Přihlášení proběhlo. Okno můžete zavřít a vrátit se do aplikace.</p>"
    } else {
        "<h2>QR Kasa EET</h2><p>Přihlášení se nepodařilo. Zkuste to v aplikaci znovu.</p>"
    };
    let html = format!("<!doctype html><meta charset=utf-8><body style=\"font-family:sans-serif;margin:3em\">{page}");
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    if !ok {
        let why = query.get("error").cloned().unwrap_or_else(|| "cancelled".into());
        return Err(SyncError::Other(why));
    }

    // exchange the code for tokens
    let res = agent().post(TOKEN_URL).send_form(&[
        ("client_id", DESKTOP_CLIENT_ID),
        ("client_secret", DESKTOP_CLIENT_SECRET),
        ("code", query["code"].as_str()),
        ("code_verifier", verifier.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("grant_type", "authorization_code"),
    ]);
    let v = json_response(res)?;
    v["refresh_token"].as_str().map(str::to_string).ok_or_else(|| SyncError::Other("no refresh token".into()))
}

/// Android: the account picker and the consent screen of Google Play services. Returns a
/// marker instead of a refresh token (`connect` asks for a fresh access token every run).
#[cfg(target_os = "android")]
pub fn sign_in() -> Result<String, SyncError> {
    crate::android::drive_token(true).map_err(SyncError::Other)?;
    Ok(ANDROID_SIGNED_IN.to_string())
}

#[cfg(target_os = "android")]
const ANDROID_SIGNED_IN: &str = "android";

/// iOS: not done yet (needs its own OAuth client and the system web sign-in).
#[cfg(target_os = "ios")]
pub fn sign_in() -> Result<String, SyncError> {
    Err(SyncError::Other("not supported on this device yet".into()))
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
fn open_browser(url: &str) -> std::io::Result<()> {
    use std::process::Command;
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.spawn().map(|_| ())
}

#[cfg_attr(not(any(target_os = "windows", target_os = "linux", target_os = "macos")), allow(dead_code))]
fn random_string(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    let _ = getrandom::getrandom(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// Percent-encoding for URL query values.
#[cfg_attr(not(any(target_os = "windows", target_os = "linux", target_os = "macos")), allow(dead_code))]
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg_attr(not(any(target_os = "windows", target_os = "linux", target_os = "macos")), allow(dead_code))]
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_coding() {
        assert_eq!(encode("http://127.0.0.1:5000"), "http%3A%2F%2F127.0.0.1%3A5000");
        assert_eq!(decode("4%2F0Ab_c-d"), "4/0Ab_c-d");
        assert_eq!(decode("a%2"), "a%2");
    }
}
