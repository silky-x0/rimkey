use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

pub const LAYER_SHELL: (&str, u32) = ("zwlr_layer_shell_v1", 4);

/// A Wayland compositor for one client that asks for the globals up to `asks` times. It ends when it
/// is asked once more, or when the client has been quiet for a while.
pub fn start(socket: &Path, globals: &'static [(&str, u32)], asks: u32) {
    let listener = UnixListener::bind(socket).unwrap();
    thread::spawn(move || {
        serve(
            listener.accept().unwrap().0,
            globals,
            Some(asks),
            None,
            Duration::from_millis(500),
        );
    });
}

/// A Wayland compositor for one client that stays open until the returned sender is used or
/// dropped.
#[allow(dead_code)]
pub fn start_closable(socket: &Path, globals: &'static [(&str, u32)]) -> Sender<()> {
    let listener = UnixListener::bind(socket).unwrap();
    let (close, closed) = mpsc::channel();
    thread::spawn(move || {
        serve(
            listener.accept().unwrap().0,
            globals,
            None,
            Some(closed),
            Duration::from_millis(20),
        );
    });
    close
}

fn serve(
    mut client: UnixStream,
    globals: &[(&str, u32)],
    mut asks: Option<u32>,
    closed: Option<Receiver<()>>,
    timeout: Duration,
) -> Option<()> {
    client.set_read_timeout(Some(timeout)).unwrap();
    let mut registry = 0;
    loop {
        if let Some(closed) = &closed
            && !matches!(closed.try_recv(), Err(TryRecvError::Empty))
        {
            return None;
        }
        let header_words = match read_words(&mut client, 2, closed.is_some()) {
            Some(Some(words)) => words,
            Some(None) => continue,
            None => return None,
        };
        let [object, header] = header_words[..] else {
            return None;
        };
        let (words, opcode) = (header as usize >> 18, header & 0xffff);
        let arguments = read_words(&mut client, words - 2, false)??;
        let new = arguments.last().copied().unwrap_or_default();
        match (object, opcode) {
            (1, 0) => {
                send(&mut client, new, 0, &[0])?;
                send(&mut client, 1, 1, &[new])?;
            }
            (1, 1) => {
                if let Some(left) = &mut asks {
                    *left = left.checked_sub(1)?;
                }
                registry = new;
                for (number, (name, version)) in (0..).zip(globals) {
                    let mut text = [name.as_bytes(), &[0]].concat();
                    let mut event = vec![number, text.len() as u32];
                    text.resize(text.len().next_multiple_of(4), 0);
                    event.extend(text.chunks(4).map(word));
                    event.push(*version);
                    send(&mut client, new, 0, &event)?;
                }
            }
            (object, 0) if object == registry => {
                // The toolkit waits twice for an event of one of its objects.
                if globals[arguments[0] as usize].0 == "wl_shm" {
                    send(&mut client, new, 0, &[0])?;
                    thread::sleep(Duration::from_millis(100));
                    send(&mut client, new, 0, &[1])?;
                }
            }
            _ => {}
        }
    }
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_ne_bytes(bytes.try_into().unwrap())
}

fn read_words(
    client: &mut UnixStream,
    count: usize,
    retry_timeout: bool,
) -> Option<Option<Vec<u32>>> {
    let mut bytes = vec![0; count * 4];
    match client.read_exact(&mut bytes) {
        Ok(()) => Some(Some(bytes.chunks(4).map(word).collect())),
        Err(error)
            if retry_timeout
                && matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
        {
            Some(None)
        }
        Err(_) => None,
    }
}

fn send(client: &mut UnixStream, object: u32, opcode: u32, arguments: &[u32]) -> Option<()> {
    let size = 8 + 4 * arguments.len() as u32;
    let words = [&[object, size << 16 | opcode], arguments].concat();
    let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_ne_bytes).collect();
    client.write_all(&bytes).ok()
}
