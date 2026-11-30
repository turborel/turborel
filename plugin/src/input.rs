//! \[DESIGN\] The reader of a plug-in's standard input (RULES.md D167,
//! R-SAFE-5). It is a named thread of the plug-in's own process. It reads
//! each frame the database writes and hands its message on, so a call
//! running hears a CANCEL. It ends with its input, or with the first frame
//! it refuses, which it hands on as an error.

use std::io::Read;
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use turborel::plugin::limits::DEFAULT_MAX_MESSAGE_BYTES;
use turborel::plugin::wire::{Message, read_frame};

/// The name of the thread.
const NAME: &str = "turborel-plugin-input";

/// What the thread hands on. It is a message, or why the input was refused.
pub(super) type Input = Result<Message, String>;

/// \[DESIGN\] The longest frame read before HELLO gives the limit. It is
/// PLUGINS.MAX_MESSAGE_BYTES's default, and HELLO is far shorter.
const BEFORE_HELLO: u64 = DEFAULT_MAX_MESSAGE_BYTES;

/// The longest frame read once HELLO gave `max`. A HELLO of 0 sets no
/// limit, so a frame may be as long as its length field allows.
fn limit_of(max: u64) -> u64 {
    if max == 0 { u64::from(u32::MAX) } else { max }
}

/// The messages `input` holds, read on a thread of their own. A frame
/// longer than PLUGINS.MAX_MESSAGE_BYTES, as HELLO gave it, or one that is
/// no message, is handed on as an error, and the thread ends there.
///
/// # Errors
///
/// If the thread cannot be started.
pub(super) fn messages(mut input: impl Read + Send + 'static) -> std::io::Result<Receiver<Input>> {
    let (to, from) = channel();
    thread::Builder::new().name(NAME.to_owned()).spawn(move || {
        let mut most = BEFORE_HELLO;
        loop {
            let message = match read_frame(&mut input, most) {
                Ok(Some(body)) => Message::decode(&body).map_err(|e| e.msg),
                Ok(None) => return,
                Err(e) => Err(e.msg),
            };
            if let Ok(Message::Hello(h)) = &message {
                most = limit_of(h.max_message_bytes);
            }
            let failed = message.is_err();
            let heard = to.send(message).is_ok();
            if failed || !heard {
                return;
            }
        }
    })?;
    Ok(from)
}
