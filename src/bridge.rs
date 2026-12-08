use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    sync::mpsc,
    thread,
    time::Duration,
};

pub(crate) const TOKEN_VARIABLE: &str = "LIKOMA_ATTACH_TOKEN";
const REPLY_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_LINE: u64 = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "request", rename_all = "snake_case")]
pub(crate) enum Request {
    Tab {
        path: Option<String>,
    },
    Selection,
    Tabs,
    Password {
        path: String,
    },
    GotoPage {
        path: Option<String>,
        page: usize,
    },
    Highlight {
        marks: Vec<Mark>,
    },
    AddNote {
        notes: Vec<NoteItem>,
    },
    FillForm {
        path: String,
        fields: Vec<crate::pdf::forms::FormFieldUpdate>,
    },
    Redact {
        marks: Vec<Mark>,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct NoteItem {
    pub path: String,
    pub page: usize,
    pub quote: String,
    pub body: String,
    pub rect: [f32; 4],
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct Mark {
    pub path: String,
    pub page: usize,
    pub quote: String,
    pub rects: Vec<[f32; 4]>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, schemars::JsonSchema)]
pub(crate) struct TabInfo {
    pub path: String,
    pub title: String,
    pub page: usize,
    pub page_count: usize,
    pub locked: bool,
    pub active: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, schemars::JsonSchema)]
pub(crate) struct OpenDocuments {
    pub documents: Vec<TabInfo>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, schemars::JsonSchema)]
pub(crate) struct SelectionInfo {
    pub path: Option<String>,
    pub page: Option<usize>,
    pub text: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub(crate) enum Reply {
    Tab(TabInfo),
    Tabs(OpenDocuments),
    Selection(SelectionInfo),
    Password { password: Option<String> },
    Done { message: String },
    Error { message: String },
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    token: String,
    #[serde(flatten)]
    request: Request,
}

pub(crate) struct Call {
    pub request: Request,
    reply: mpsc::Sender<Reply>,
}

impl Call {
    #[cfg(test)]
    pub fn new(request: Request) -> (Self, mpsc::Receiver<Reply>) {
        let (reply, answer) = mpsc::channel();
        (Self { request, reply }, answer)
    }

    pub fn answer(self, reply: Reply) {
        let _ = self.reply.send(reply);
    }
}

pub(crate) struct Listener {
    pub endpoint: String,
    pub token: String,
    folder: Option<PathBuf>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(folder) = &self.folder {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

fn token() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|error| {
        anyhow::anyhow!("No randomness is available for the agent token: {error}")
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn serve_connection(
    stream: impl Read + Write,
    token: &str,
    calls: &async_channel::Sender<Call>,
) -> Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    (&mut reader).take(MAX_LINE).read_line(&mut line)?;
    let reply = match serde_json::from_str::<Envelope>(&line) {
        Ok(envelope) if envelope.token == token => {
            let (reply, answer) = mpsc::channel();
            calls.send_blocking(Call {
                request: envelope.request,
                reply,
            })?;
            answer
                .recv_timeout(REPLY_TIMEOUT)
                .unwrap_or_else(|_| Reply::Error {
                    message: "Likoma did not answer in time.".into(),
                })
        }
        Ok(_) => Reply::Error {
            message: "The attach token is not valid.".into(),
        },
        Err(error) => Reply::Error {
            message: format!("The request could not be read: {error}"),
        },
    };
    let mut stream = reader.into_inner();
    serde_json::to_writer(&mut stream, &reply)?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    Ok(())
}

#[cfg(unix)]
pub(crate) fn listen() -> Result<(Listener, async_channel::Receiver<Call>)> {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};

    let token = token()?;
    let folder = std::env::temp_dir().join(format!("likoma-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("Could not create {}", folder.display()))?;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    let socket = folder.join("agent.sock");
    let listener = UnixListener::bind(&socket)
        .with_context(|| format!("Could not listen on {}", socket.display()))?;
    let (calls, receiver) = async_channel::unbounded();
    let secret = token.clone();
    thread::Builder::new()
        .name("agent-bridge".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let (calls, secret) = (calls.clone(), secret.clone());
                let _ = thread::Builder::new()
                    .name("agent-bridge-call".into())
                    .spawn(move || serve_connection(stream, &secret, &calls));
            }
        })
        .context("Could not start the agent bridge")?;
    Ok((
        Listener {
            endpoint: format!("unix:{}", socket.display()),
            token,
            folder: Some(folder),
        },
        receiver,
    ))
}

#[cfg(not(unix))]
pub(crate) fn listen() -> Result<(Listener, async_channel::Receiver<Call>)> {
    use std::net::TcpListener;

    let token = token()?;
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).context("Could not listen on a local port")?;
    let port = listener.local_addr()?.port();
    let (calls, receiver) = async_channel::unbounded();
    let secret = token.clone();
    thread::Builder::new()
        .name("agent-bridge".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let (calls, secret) = (calls.clone(), secret.clone());
                let _ = thread::Builder::new()
                    .name("agent-bridge-call".into())
                    .spawn(move || serve_connection(stream, &secret, &calls));
            }
        })
        .context("Could not start the agent bridge")?;
    Ok((
        Listener {
            endpoint: format!("tcp:127.0.0.1:{port}"),
            token,
            folder: None,
        },
        receiver,
    ))
}

fn exchange(mut stream: impl Read + Write, line: &[u8]) -> Result<Reply> {
    stream.write_all(line)?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut answer = String::new();
    (&mut reader).take(MAX_LINE).read_line(&mut answer)?;
    serde_json::from_str(&answer).context("Likoma sent a reply that could not be read")
}

pub(crate) fn call(endpoint: &str, token: &str, request: Request) -> Result<Reply> {
    let mut line = serde_json::to_vec(&Envelope {
        token: token.to_string(),
        request,
    })?;
    line.push(b'\n');
    if let Some(address) = endpoint.strip_prefix("tcp:") {
        let stream = std::net::TcpStream::connect(address)
            .with_context(|| format!("Could not reach Likoma at {address}"))?;
        stream.set_read_timeout(Some(REPLY_TIMEOUT * 2))?;
        return exchange(stream, &line);
    }
    #[cfg(unix)]
    if let Some(path) = endpoint.strip_prefix("unix:") {
        let stream = std::os::unix::net::UnixStream::connect(path)
            .with_context(|| format!("Could not reach Likoma at {path}"))?;
        stream.set_read_timeout(Some(REPLY_TIMEOUT * 2))?;
        return exchange(stream, &line);
    }
    anyhow::bail!("{endpoint} is not a Likoma endpoint")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_reach_the_listener_and_wrong_tokens_are_refused() {
        let (listener, calls) = listen().unwrap();
        let answering = thread::spawn(move || {
            let call = calls.recv_blocking().unwrap();
            assert_eq!(
                call.request,
                Request::GotoPage {
                    path: None,
                    page: 3
                }
            );
            call.answer(Reply::Done {
                message: "Moved".into(),
            });
        });
        let reply = call(
            &listener.endpoint,
            &listener.token,
            Request::GotoPage {
                path: None,
                page: 3,
            },
        )
        .unwrap();
        assert_eq!(
            reply,
            Reply::Done {
                message: "Moved".into()
            }
        );
        answering.join().unwrap();
        let refused = call(&listener.endpoint, "not-the-token", Request::Selection).unwrap();
        assert!(matches!(refused, Reply::Error { message } if message.contains("token")));
        assert_eq!(listener.token.len(), 32);
        assert!(call("ftp:nowhere", &listener.token, Request::Selection).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = listener.folder.clone().unwrap();
            let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
            drop(listener);
            assert!(!folder.exists());
        }
    }
}
