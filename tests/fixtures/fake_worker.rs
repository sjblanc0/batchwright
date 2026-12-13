//! Scripted Cap'n Proto worker used by server and supervisor tests.

use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use batchwright::batchwright_capnp::envelope;
use batchwright::rpc;
use capnp::message::Builder;

const MAX_FRAME_BYTES: usize = 1_048_576;

#[derive(Clone, Default)]
struct Options {
    ready_delay_ms: u64,
    token_delay_ms: u64,
    slow_token_delay_ms: u64,
    malformed_after_ready: bool,
    exit_after_ready: bool,
    crash_on_prompt: Option<String>,
    shutdown_dir: Option<PathBuf>,
    listen: Option<String>,
}

type WorkerWriter = Arc<Mutex<Box<dyn Write + Send>>>;

struct ActiveRequest {
    request_id: u64,
    cancel: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("fake worker failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let options = parse_options()?;
    let (mut reader, writer): (Box<dyn BufRead + Send>, WorkerWriter) =
        if let Some(listen) = &options.listen {
            let listener = TcpListener::bind(listen)?;
            let (stream, _) = listener.accept()?;
            let read_stream = stream.try_clone()?;
            (
                Box::new(BufReader::new(read_stream)),
                Arc::new(Mutex::new(Box::new(stream))),
            )
        } else {
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            (
                Box::new(BufReader::new(stdin)),
                Arc::new(Mutex::new(Box::new(BufWriter::new(stdout)))),
            )
        };

    let message = rpc::read_envelope(&mut reader, MAX_FRAME_BYTES, None)?;

    let (model_id, max_model_len) = {
        let envelope = message.get_root::<envelope::Reader>()?;
        let which = envelope.which()?;
        let envelope::Which::Hello(hello) = which else {
            return Err("expected hello".into());
        };
        let hello = hello?;
        let model_id = hello.get_model_id()?.to_string()?;
        (model_id, hello.get_max_model_len())
    };

    let mut ready_delay = options.ready_delay_ms;
    if model_id.contains("slow") {
        ready_delay += 500;
    }
    if ready_delay > 0 {
        thread::sleep(Duration::from_millis(ready_delay));
    }

    send_ready(&writer, &model_id, max_model_len)?;
    if options.malformed_after_ready {
        let mut out = writer.lock().expect("fake worker writer poisoned");
        out.write_all(&3_u32.to_be_bytes())?;
        out.write_all(&[1, 2, 3])?;
        out.flush()?;
        return Ok(());
    }
    if options.exit_after_ready {
        return Ok(());
    }

    let mut active: Option<ActiveRequest> = None;
    loop {
        let message = match rpc::read_envelope(&mut reader, MAX_FRAME_BYTES, Some(&model_id)) {
            Ok(message) => message,
            Err(_) => {
                if let Some(active) = active.take() {
                    active.cancel.store(true, Ordering::SeqCst);
                    let _ = active.join.join();
                }
                return Ok(());
            }
        };

        let envelope = message.get_root::<envelope::Reader>()?;
        let which = envelope.which()?;
        match which {
            envelope::Which::Generate(generate) => {
                if let Some(previous) = active.take() {
                    let _ = previous.join.join();
                }

                let generate = generate?;
                let request_id = envelope.get_request_id();
                let sequence_id = envelope.get_sequence_id();
                let prompt = generate.get_prompt()?.to_string()?;
                let max_tokens = generate.get_max_tokens();
                let cancel = Arc::new(AtomicBool::new(false));
                let writer = writer.clone();
                let model_id = model_id.clone();
                let options = options.clone();
                let cancel_thread = cancel.clone();

                let join = thread::spawn(move || {
                    let result = generate_tokens(
                        &writer,
                        &model_id,
                        request_id,
                        sequence_id,
                        &prompt,
                        max_tokens,
                        &options,
                        &cancel_thread,
                    );
                    if let Err(error) = result {
                        eprintln!("fake generation failed: {error}");
                    }
                });

                active = Some(ActiveRequest {
                    request_id,
                    cancel,
                    join,
                });
            }
            envelope::Which::Cancel(cancel) => {
                let cancel = cancel?;
                if let Some(active) = active.as_ref() {
                    if active.request_id == cancel.get_sequence_id() {
                        active.cancel.store(true, Ordering::SeqCst);
                    }
                }
            }
            envelope::Which::Shutdown(_) => {
                if let Some(active) = active.take() {
                    active.cancel.store(true, Ordering::SeqCst);
                    let _ = active.join.join();
                }
                send_bye(&writer, &model_id)?;
                write_shutdown_marker(&options, &model_id);
                return Ok(());
            }
            _ => return Err("unexpected server message".into()),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn generate_tokens(
    writer: &WorkerWriter,
    model_id: &str,
    request_id: u64,
    sequence_id: u64,
    prompt: &str,
    max_tokens: u32,
    options: &Options,
    cancel: &AtomicBool,
) -> Result<(), Box<dyn std::error::Error>> {
    let delay = if prompt.contains("slow") || model_id.contains("slow") {
        options.slow_token_delay_ms.max(options.token_delay_ms)
    } else {
        options.token_delay_ms
    };
    let crash = prompt.contains("crash")
        || options
            .crash_on_prompt
            .as_ref()
            .is_some_and(|needle| prompt.contains(needle));

    for index in 0..max_tokens {
        if cancel.load(Ordering::SeqCst) {
            send_cancelled(writer, model_id, request_id, sequence_id, index)?;
            return Ok(());
        }
        if delay > 0 && sleep_with_cancel(delay, cancel) {
            send_cancelled(writer, model_id, request_id, sequence_id, index)?;
            return Ok(());
        }
        if crash && index >= 1 {
            std::process::exit(17);
        }

        send_token(writer, model_id, request_id, sequence_id, index, index + 1)?;
    }

    send_finished(writer, model_id, request_id, sequence_id, max_tokens)?;
    Ok(())
}

fn sleep_with_cancel(delay_ms: u64, cancel: &AtomicBool) -> bool {
    let mut remaining = delay_ms;
    while remaining > 0 {
        if cancel.load(Ordering::SeqCst) {
            return true;
        }
        let slice = remaining.min(10);
        thread::sleep(Duration::from_millis(slice));
        remaining -= slice;
    }
    cancel.load(Ordering::SeqCst)
}

fn write_shutdown_marker(options: &Options, model_id: &str) {
    if let Some(dir) = &options.shutdown_dir {
        let safe_model = model_id
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect::<String>();
        let _ = fs::create_dir_all(dir);
        let _ = fs::write(dir.join(format!("{safe_model}.shutdown")), b"bye");
    }
}

fn send_ready(
    writer: &WorkerWriter,
    model_id: &str,
    max_model_len: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<envelope::Builder>();
        set_common(&mut envelope, model_id, 0, 0, 0);
        let mut ready = envelope.init_ready();
        ready.set_model_id(model_id);
        ready.set_device("cpu");
        ready.set_dtype("float32");
        ready.set_max_model_len(max_model_len);
        ready.set_vocab_size(256);
        ready.set_has_eos(false);
        ready.set_eos_token_id(-1);
    }

    write_message(writer, &message)
}

fn send_token(
    writer: &WorkerWriter,
    model_id: &str,
    request_id: u64,
    sequence_id: u64,
    token_index: u32,
    event_seq: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<envelope::Builder>();
        set_common(&mut envelope, model_id, request_id, sequence_id, event_seq);
        let mut token = envelope.init_token();
        token.set_token_id(token_index as i32);
        token.set_text(format!("{model_id}:{token_index}"));
    }

    write_message(writer, &message)
}

fn send_finished(
    writer: &WorkerWriter,
    model_id: &str,
    request_id: u64,
    sequence_id: u64,
    completion_tokens: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<envelope::Builder>();
        set_common(
            &mut envelope,
            model_id,
            request_id,
            sequence_id,
            completion_tokens + 1,
        );
        let mut finished = envelope.init_finished();
        finished.set_finish_reason("length");
        finished.set_prompt_tokens(1);
        finished.set_completion_tokens(completion_tokens);
    }

    write_message(writer, &message)
}

fn send_cancelled(
    writer: &WorkerWriter,
    model_id: &str,
    request_id: u64,
    sequence_id: u64,
    completion_tokens: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<envelope::Builder>();
        set_common(
            &mut envelope,
            model_id,
            request_id,
            sequence_id,
            completion_tokens + 1,
        );
        let mut cancelled = envelope.init_cancelled();
        cancelled.set_reason("cancelled");
        cancelled.set_prompt_tokens(1);
        cancelled.set_completion_tokens(completion_tokens);
    }

    write_message(writer, &message)
}

fn send_bye(writer: &WorkerWriter, model_id: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<envelope::Builder>();
        set_common(&mut envelope, model_id, 0, 0, 0);
        envelope.init_bye();
    }

    write_message(writer, &message)
}

fn set_common(
    envelope: &mut envelope::Builder<'_>,
    model_id: &str,
    request_id: u64,
    sequence_id: u64,
    event_seq: u32,
) {
    envelope.set_version(rpc::PROTOCOL_VERSION);
    envelope.set_request_id(request_id);
    envelope.set_sequence_id(sequence_id);
    envelope.set_event_seq(event_seq);
    envelope.set_model_id(model_id);
}

fn write_message(
    writer: &WorkerWriter,
    message: &Builder<capnp::message::HeapAllocator>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut writer = writer.lock().expect("fake worker writer poisoned");
    rpc::write_envelope(&mut *writer, message, MAX_FRAME_BYTES)?;
    Ok(())
}

fn parse_options() -> Result<Options, Box<dyn std::error::Error>> {
    let mut options = Options {
        slow_token_delay_ms: 100,
        ..Options::default()
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ready-delay-ms" => options.ready_delay_ms = next_u64(&mut args)?,
            "--token-delay-ms" => options.token_delay_ms = next_u64(&mut args)?,
            "--slow-token-delay-ms" => options.slow_token_delay_ms = next_u64(&mut args)?,
            "--malformed-after-ready" => options.malformed_after_ready = true,
            "--exit-after-ready" => options.exit_after_ready = true,
            "--crash-on-prompt" => {
                options.crash_on_prompt = Some(
                    args.next()
                        .ok_or_else(|| "missing --crash-on-prompt value".to_string())?,
                );
            }
            "--shutdown-dir" => {
                options.shutdown_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "missing --shutdown-dir value".to_string())?,
                ));
            }
            "--listen" => {
                options.listen = Some(
                    args.next()
                        .ok_or_else(|| "missing --listen value".to_string())?,
                );
            }
            other => return Err(format!("unknown fake worker argument: {other}").into()),
        }
    }
    Ok(options)
}

fn next_u64(args: &mut impl Iterator<Item = String>) -> Result<u64, Box<dyn std::error::Error>> {
    let value = args
        .next()
        .ok_or_else(|| "missing numeric argument".to_string())?;
    Ok(value.parse()?)
}
