//! Optional OpenAI Realtime speech-to-speech transport for OCP Voice V2.
//!
//! Runtime keeps microphone capture, client VAD, AEC, playback cancellation and
//! barge-in authority. Kernel owns the API credential and WebSocket. OCP sends
//! manual activity boundaries so server VAD is disabled; activity start cancels
//! any in-flight response and clears the remote input buffer, activity end
//! commits the buffered audio and creates one response.

use std::collections::VecDeque;
use std::fmt;
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Error as WebSocketError, Message, WebSocket};

pub const OPENAI_REALTIME_MODEL: &str = "gpt-realtime-2.1";
pub const OPENAI_REALTIME_INPUT_RATE: u32 = 16_000;
pub const OPENAI_REALTIME_WIRE_RATE: u32 = 24_000;
pub const OPENAI_REALTIME_OUTPUT_RATE: u32 = 24_000;
const REALTIME_ENDPOINT: &str = "wss://api.openai.com/v1/realtime";
const SETUP_TIMEOUT: Duration = Duration::from_secs(5);
const READ_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenAiRealtimeVoiceEvent {
    Ready,
    InputTranscript(String),
    OutputTranscript(String),
    Audio(Vec<u8>),
    TurnComplete,
    Interrupted,
    Error(&'static str),
    Closed,
}

#[derive(Debug)]
pub enum OpenAiRealtimeVoiceStartError {
    MissingCredential,
    WorkerSpawnFailed,
}

impl fmt::Display for OpenAiRealtimeVoiceStartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCredential => f.write_str("OpenAI Realtime credential is missing"),
            Self::WorkerSpawnFailed => f.write_str("OpenAI Realtime worker could not be started"),
        }
    }
}
impl std::error::Error for OpenAiRealtimeVoiceStartError {}

#[derive(Debug)]
enum Command {
    ActivityStart,
    Audio(Vec<u8>),
    ActivityEnd,
    Close,
}

#[derive(Clone)]
pub struct OpenAiRealtimeVoiceControl {
    commands: Sender<Command>,
}
impl OpenAiRealtimeVoiceControl {
    pub fn activity_start(&self) -> bool {
        self.commands.send(Command::ActivityStart).is_ok()
    }
    pub fn send_pcm16(&self, pcm_le: Vec<u8>) -> bool {
        if pcm_le.is_empty() || !pcm_le.len().is_multiple_of(2) {
            return false;
        }
        self.commands.send(Command::Audio(pcm_le)).is_ok()
    }
    pub fn activity_end(&self) -> bool {
        self.commands.send(Command::ActivityEnd).is_ok()
    }
    pub fn close(&self) -> bool {
        self.commands.send(Command::Close).is_ok()
    }
}

pub struct OpenAiRealtimeVoiceEvents {
    events: Receiver<OpenAiRealtimeVoiceEvent>,
    worker: Option<JoinHandle<()>>,
}
impl OpenAiRealtimeVoiceEvents {
    pub fn recv(&self) -> Option<OpenAiRealtimeVoiceEvent> {
        self.events.recv().ok()
    }
    pub fn join(mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn start_openai_realtime_voice(
    api_key: String,
    system_instruction: String,
) -> Result<(OpenAiRealtimeVoiceControl, OpenAiRealtimeVoiceEvents), OpenAiRealtimeVoiceStartError>
{
    if api_key.trim().is_empty() {
        return Err(OpenAiRealtimeVoiceStartError::MissingCredential);
    }
    let instruction = system_instruction
        .trim()
        .chars()
        .take(2400)
        .collect::<String>();
    let (command_tx, command_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("ocp-openai-realtime-voice".to_owned())
        .spawn(move || run_worker(api_key, instruction, command_rx, event_tx))
        .map_err(|_| OpenAiRealtimeVoiceStartError::WorkerSpawnFailed)?;
    Ok((
        OpenAiRealtimeVoiceControl {
            commands: command_tx,
        },
        OpenAiRealtimeVoiceEvents {
            events: event_rx,
            worker: Some(worker),
        },
    ))
}

fn run_worker(
    mut api_key: String,
    system_instruction: String,
    commands: Receiver<Command>,
    events: Sender<OpenAiRealtimeVoiceEvent>,
) {
    let endpoint = format!("{REALTIME_ENDPOINT}?model={OPENAI_REALTIME_MODEL}");
    let Ok(mut request) = endpoint.into_client_request() else {
        let _ = events.send(OpenAiRealtimeVoiceEvent::Error(
            "openai-realtime-request-invalid",
        ));
        api_key.clear();
        return;
    };
    let auth = format!("Bearer {api_key}");
    let Ok(auth_header) = HeaderValue::from_str(&auth) else {
        let _ = events.send(OpenAiRealtimeVoiceEvent::Error(
            "openai-realtime-credential-invalid",
        ));
        api_key.clear();
        return;
    };
    request.headers_mut().insert("Authorization", auth_header);
    api_key.clear();
    let Ok((mut socket, _)) = connect(request) else {
        let _ = events.send(OpenAiRealtimeVoiceEvent::Error(
            "openai-realtime-connect-failed",
        ));
        return;
    };
    set_read_timeout(&mut socket, SETUP_TIMEOUT);
    if send_json(&mut socket, session_update(&system_instruction)).is_err() {
        let _ = events.send(OpenAiRealtimeVoiceEvent::Error(
            "openai-realtime-setup-send-failed",
        ));
        return;
    }

    let mut ready = false;
    let mut response_active = false;
    let mut closing = false;
    let mut pending = VecDeque::<Command>::new();
    while !closing {
        loop {
            match commands.try_recv() {
                Ok(Command::Close) | Err(TryRecvError::Disconnected) => {
                    closing = true;
                    break;
                }
                Ok(command) if ready => {
                    if send_command(&mut socket, command, &mut response_active).is_err() {
                        let _ = events.send(OpenAiRealtimeVoiceEvent::Error(
                            "openai-realtime-send-failed",
                        ));
                        closing = true;
                        break;
                    }
                }
                Ok(command) => pending.push_back(command),
                Err(TryRecvError::Empty) => break,
            }
        }
        if closing {
            break;
        }
        set_read_timeout(
            &mut socket,
            if ready {
                READ_POLL_INTERVAL
            } else {
                SETUP_TIMEOUT
            },
        );
        match socket.read() {
            Ok(Message::Text(text)) => {
                for event in parse_server_message(text.as_str(), &mut ready, &mut response_active) {
                    let terminal = matches!(
                        event,
                        OpenAiRealtimeVoiceEvent::Error(_) | OpenAiRealtimeVoiceEvent::Closed
                    );
                    let _ = events.send(event);
                    if terminal {
                        closing = true;
                        break;
                    }
                }
                if ready {
                    while let Some(command) = pending.pop_front() {
                        if send_command(&mut socket, command, &mut response_active).is_err() {
                            let _ = events.send(OpenAiRealtimeVoiceEvent::Error(
                                "openai-realtime-send-failed",
                            ));
                            closing = true;
                            break;
                        }
                    }
                }
            }
            Ok(Message::Close(_)) => {
                let _ = events.send(OpenAiRealtimeVoiceEvent::Closed);
                break;
            }
            Ok(_) => {}
            Err(error) if is_timeout(&error) => {}
            Err(_) => {
                let _ = events.send(OpenAiRealtimeVoiceEvent::Error(
                    "openai-realtime-read-failed",
                ));
                break;
            }
        }
    }
    let _ = socket.close(None);
}

fn session_update(instruction: &str) -> Value {
    json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "model": OPENAI_REALTIME_MODEL,
            "output_modalities": ["audio"],
            "instructions": instruction,
            "audio": {
                "input": {
                    "format": {"type": "audio/pcm", "rate": OPENAI_REALTIME_WIRE_RATE},
                    "transcription": {"model": "gpt-live-transcribe"},
                    "turn_detection": null
                },
                "output": {
                    "format": {"type": "audio/pcm", "rate": OPENAI_REALTIME_OUTPUT_RATE},
                    "voice": "marin"
                }
            }
        }
    })
}

fn send_command(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    command: Command,
    response_active: &mut bool,
) -> Result<(), WebSocketError> {
    match command {
        Command::ActivityStart => {
            if *response_active {
                send_json(socket, json!({"type":"response.cancel"}))?;
            }
            *response_active = false;
            send_json(socket, json!({"type":"input_audio_buffer.clear"}))
        }
        Command::Audio(pcm16) => {
            let wire = resample_pcm16_16k_to_24k(&pcm16);
            send_json(
                socket,
                json!({
                    "type":"input_audio_buffer.append",
                    "audio":base64::engine::general_purpose::STANDARD.encode(wire)
                }),
            )
        }
        Command::ActivityEnd => {
            send_json(socket, json!({"type":"input_audio_buffer.commit"}))?;
            *response_active = true;
            send_json(socket, json!({"type":"response.create"}))
        }
        Command::Close => Ok(()),
    }
}

fn parse_server_message(
    text: &str,
    ready: &mut bool,
    response_active: &mut bool,
) -> Vec<OpenAiRealtimeVoiceEvent> {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return vec![];
    };
    let event_type = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match event_type {
        "session.updated" => {
            *ready = true;
            vec![OpenAiRealtimeVoiceEvent::Ready]
        }
        "conversation.item.input_audio_transcription.delta" => value
            .get("delta")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(|text| vec![OpenAiRealtimeVoiceEvent::InputTranscript(text.to_owned())])
            .unwrap_or_default(),
        "conversation.item.input_audio_transcription.completed" => value
            .get("transcript")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(|text| vec![OpenAiRealtimeVoiceEvent::InputTranscript(text.to_owned())])
            .unwrap_or_default(),
        "response.output_audio_transcript.delta" => value
            .get("delta")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(|text| vec![OpenAiRealtimeVoiceEvent::OutputTranscript(text.to_owned())])
            .unwrap_or_default(),
        "response.output_audio.delta" => value
            .get("delta")
            .and_then(Value::as_str)
            .and_then(|encoded| {
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()
            })
            .filter(|audio| !audio.is_empty())
            .map(|audio| vec![OpenAiRealtimeVoiceEvent::Audio(audio)])
            .unwrap_or_default(),
        "response.cancelled" => {
            *response_active = false;
            vec![OpenAiRealtimeVoiceEvent::Interrupted]
        }
        "response.done" => {
            *response_active = false;
            let status = value
                .pointer("/response/status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match status {
                "completed" => vec![OpenAiRealtimeVoiceEvent::TurnComplete],
                "cancelled" | "interrupted" => vec![OpenAiRealtimeVoiceEvent::Interrupted],
                _ => vec![OpenAiRealtimeVoiceEvent::Error(
                    "openai-realtime-response-failed",
                )],
            }
        }
        "error" => vec![OpenAiRealtimeVoiceEvent::Error(
            "openai-realtime-provider-error",
        )],
        _ => vec![],
    }
}

fn resample_pcm16_16k_to_24k(input: &[u8]) -> Vec<u8> {
    if input.len() < 4 || !input.len().is_multiple_of(2) {
        return input.to_vec();
    }
    let samples = input
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| i16::from_le_bytes(*chunk))
        .collect::<Vec<_>>();
    let output_len = samples.len() * 3 / 2;
    let mut out = Vec::with_capacity(output_len * 2);
    for output_index in 0..output_len {
        let source_num = output_index * 2;
        let base = source_num / 3;
        let fraction = source_num % 3;
        let a = i32::from(samples[base.min(samples.len() - 1)]);
        let b = i32::from(samples[(base + 1).min(samples.len() - 1)]);
        let sample = ((a * (3 - fraction as i32) + b * fraction as i32) / 3) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn send_json(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    value: Value,
) -> Result<(), WebSocketError> {
    socket.send(Message::Text(value.to_string().into()))
}
fn set_read_timeout(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, timeout: Duration) {
    match socket.get_mut() {
        MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(timeout));
        }
        MaybeTlsStream::NativeTls(stream) => {
            let _ = stream.get_mut().set_read_timeout(Some(timeout));
        }
        _ => {}
    }
}
fn is_timeout(error: &WebSocketError) -> bool {
    matches!(error, WebSocketError::Io(io_error) if matches!(io_error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_uses_manual_vad_and_current_realtime_model() {
        let value = session_update("be helpful");
        assert_eq!(value["session"]["model"], OPENAI_REALTIME_MODEL);
        assert_eq!(
            value["session"]["audio"]["input"]["turn_detection"],
            Value::Null
        );
        assert_eq!(value["session"]["audio"]["input"]["format"]["rate"], 24_000);
        assert_eq!(value["session"]["audio"]["output"]["voice"], "marin");
    }

    #[test]
    fn resampling_preserves_pcm_shape_and_rate_ratio() {
        let input = [0_i16, 1200, 2400, 3600]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        let output = resample_pcm16_16k_to_24k(&input);
        assert_eq!(output.len(), input.len() * 3 / 2);
        assert!(output.len().is_multiple_of(2));
    }

    #[test]
    fn server_events_project_only_voice_lifecycle_data() {
        let mut ready = false;
        let mut active = true;
        assert_eq!(
            parse_server_message(r#"{"type":"session.updated"}"#, &mut ready, &mut active),
            vec![OpenAiRealtimeVoiceEvent::Ready]
        );
        assert!(ready);
        assert_eq!(
            parse_server_message(
                r#"{"type":"response.output_audio_transcript.delta","delta":"hello"}"#,
                &mut ready,
                &mut active
            ),
            vec![OpenAiRealtimeVoiceEvent::OutputTranscript(
                "hello".to_owned()
            )]
        );
        assert_eq!(
            parse_server_message(
                r#"{"type":"response.done","response":{"status":"completed"}}"#,
                &mut ready,
                &mut active
            ),
            vec![OpenAiRealtimeVoiceEvent::TurnComplete]
        );
        assert!(!active);
    }
}
