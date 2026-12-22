//! End-to-end expiry-buffer tests for the Octocrab installation-token adapter.
//!
//! Drives [`OctocrabAppClient::acquire_installation_token`] against a local
//! `TcpListener` HTTP stub. The stub avoids adding an HTTP mocking dependency
//! for a single token endpoint; the choice is recorded in
//! `docs/developers-guide.md` section 12.5.
//!
//! Each case returns a current-time response `expires_at`: within the
//! configured buffer for the rejecting case and beyond it for the accepting
//! case. Octocrab's public `installation_token_with_buffer` returns only the
//! secret, so Podbot's guard evaluates the one-hour expiry derived from the
//! acquisition sample rather than this response field.

#![cfg(feature = "internal")]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use jsonwebtoken::EncodingKey;
use octocrab::Octocrab;
use octocrab::models::AppId;
use podbot::error::GitHubError;
use podbot::github::{GitHubInstallationTokenClient, OctocrabAppClient};
use rstest::rstest;

const INSTALLATION_ID: u64 = 42;
const FIXTURE_TOKEN: &str = "ghs_installation_token_fixture";

fn spawn_token_stub(expires_at: String) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("stub listener should bind");
    let address = listener
        .local_addr()
        .expect("stub listener should have an address");
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("stub should accept one request");
        let request = read_request(&mut stream);
        assert!(
            request.starts_with("POST /app/installations/42/access_tokens "),
            "stub expected the installation access-token endpoint, got: {request}",
        );
        let body = format!(
            concat!(
                r#"{{"token":"{}","expires_at":"{}","#,
                r#""permissions":{{}},"repository_selection":"all"}}"#
            ),
            FIXTURE_TOKEN, expires_at,
        );
        let response = format!(
            concat!(
                "HTTP/1.1 201 Created\r\n",
                "Content-Type: application/json\r\n",
                "Content-Length: {}\r\n",
                "Connection: close\r\n\r\n{}"
            ),
            body.len(),
            body,
        );
        stream
            .write_all(response.as_bytes())
            .expect("stub should write response");
        stream.flush().expect("stub should flush response");
    });
    (address, handle)
}

fn read_request(stream: &mut std::net::TcpStream) -> String {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 512];
    loop {
        let read = stream.read(&mut chunk).expect("stub should read request");
        if read == 0 {
            break;
        }
        let bytes = chunk
            .get(..read)
            .expect("read count should stay within the chunk buffer");
        request.extend_from_slice(bytes);
        if request.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8_lossy(&request).into_owned()
}

fn app_client(base_url: &str) -> OctocrabAppClient {
    let key = EncodingKey::from_rsa_pem(include_bytes!("fixtures/test_rsa_private_key.pem"))
        .expect("fixture RSA key should parse");
    let octocrab = Octocrab::builder()
        .app(AppId(123_456), key)
        .base_uri(base_url)
        .expect("base URI should build")
        .build()
        .expect("Octocrab client should build");
    OctocrabAppClient::new(octocrab)
}

#[rstest]
#[case::within_buffer(Duration::from_secs(3_600), 600_i64, true)]
#[case::beyond_buffer(Duration::from_secs(300), 3_600_i64, false)]
#[tokio::test]
async fn octocrab_adapter_enforces_expiry_buffer(
    #[case] expiry_buffer: Duration,
    #[case] response_lifetime_secs: i64,
    #[case] expect_rejected: bool,
) {
    let expires_at = (chrono::Utc::now() + chrono::Duration::seconds(response_lifetime_secs))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let (address, handle) = spawn_token_stub(expires_at);
    let client = app_client(&format!("http://{address}"));
    let result = client
        .acquire_installation_token(INSTALLATION_ID, expiry_buffer)
        .await;
    handle.join().expect("stub thread should finish");

    if expect_rejected {
        assert!(
            matches!(result, Err(GitHubError::TokenExpired)),
            "a buffer at the token lifetime must reject at the adapter boundary: {result:?}",
        );
    } else {
        let token = result.expect("a token beyond the buffer should be accepted");
        assert_eq!(token.token(), FIXTURE_TOKEN);
    }
}
