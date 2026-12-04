//! Debug bridge: a PC drives the UI over TCP (keys in, screen out as 40x10 text or pixels).
//!
//! Protocol, one line per request: the client says `<magic> 1 <token>` and gets `ok 320 170`;
//! then `key <name>` presses a key, `text` answers a `T` message (u32 length + UTF-8) and
//! `shot` an `F` message (u16 first row, u16 rows, RGB565 little-endian). `text` and `shot`
//! wait until the keys sent before them have been handled and the screen published again. Threads block on their
//! sockets: nothing runs while nobody is connected.

use crate::gfx::{Canvas, H, W};
use crate::key::Key;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

const HELLO_MAX: u64 = 256;
const SETTLE: Duration = Duration::from_secs(2);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The bridge token in `dir`, made (16 random bytes, mode 600) on first use.
pub fn token(dir: &Path) -> io::Result<String> {
    let path = dir.join("bridge-token");
    if let Ok(t) = std::fs::read_to_string(&path)
        && t.trim().len() >= 16
    {
        return Ok(t.trim().to_string());
    }
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let t: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::create_dir_all(dir)?;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    f.write_all(t.as_bytes())?;
    Ok(t)
}

struct Snapshot {
    done: u64,
    generation: u64,
    px: Vec<u16>,
    text: String,
}

struct Shared {
    magic: String,
    token: String,
    snap: Mutex<Snapshot>,
    drawn: Condvar,
    sent: AtomicU64,
    clients: AtomicUsize,
    stop: AtomicBool,
    keys: Mutex<Sender<Key>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

pub struct Server {
    shared: Arc<Shared>,
    keys: Receiver<Key>,
    taken: u64,
    addr: SocketAddr,
}

impl Server {
    /// Listens on `bind` (port 0 picks one, see [`addr`](Self::addr)); `wake` is called from
    /// the bridge's threads whenever the main loop has something to do.
    pub fn start(bind: impl ToSocketAddrs, magic: &str, token: String, wake: impl Fn() + Send + Sync + 'static) -> io::Result<Server> {
        let listener = TcpListener::bind(bind)?;
        let addr = listener.local_addr()?;
        let (tx, keys) = mpsc::channel();
        let shared = Arc::new(Shared {
            magic: magic.to_string(),
            token,
            snap: Mutex::new(Snapshot { done: 0, generation: 0, px: vec![0; (W * H) as usize], text: String::new() }),
            drawn: Condvar::new(),
            sent: AtomicU64::new(0),
            clients: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            keys: Mutex::new(tx),
            wake: Box::new(wake),
        });
        let sh = shared.clone();
        std::thread::Builder::new().name("bridge".into()).spawn(move || {
            for conn in listener.incoming() {
                if sh.stop.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(conn) = conn {
                    let sh = sh.clone();
                    let _ = std::thread::Builder::new().name("bridge-peer".into()).spawn(move || {
                        let _ = serve(conn, &sh);
                    });
                }
            }
        })?;
        Ok(Server { shared, keys, taken: 0, addr })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn clients(&self) -> usize {
        self.shared.clients.load(Ordering::Relaxed)
    }

    /// Keys clients sent since the last call.
    pub fn keys(&mut self) -> Vec<Key> {
        let keys: Vec<Key> = self.keys.try_iter().collect();
        self.taken += keys.len() as u64;
        keys
    }

    /// Drops keys that arrived while another program had the screen.
    pub fn keys_discard(&mut self) {
        self.keys();
    }

    /// The screen as it is after the keys taken so far; cheap while nobody is connected.
    pub fn publish(&self, canvas: &Canvas, text: impl FnOnce() -> String) {
        if self.clients() == 0 {
            return;
        }
        let mut s = lock(&self.shared.snap);
        if s.px != canvas.px || s.text.is_empty() {
            s.px.copy_from_slice(&canvas.px);
            s.text = text();
        }
        s.done = self.taken;
        s.generation += 1;
        drop(s);
        self.shared.drawn.notify_all();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, self.addr.port()).into(), Duration::from_millis(200));
    }
}

struct Connected<'a>(&'a Shared);

impl Drop for Connected<'_> {
    fn drop(&mut self) {
        self.0.clients.fetch_sub(1, Ordering::Relaxed);
    }
}

fn message(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![kind];
    m.extend((body.len() as u32).to_le_bytes());
    m.extend(body);
    m
}

fn frame(px: &[u16]) -> Vec<u8> {
    let mut m = vec![b'F'];
    m.extend(0u16.to_le_bytes());
    m.extend((H as u16).to_le_bytes());
    for p in px {
        m.extend(p.to_le_bytes());
    }
    m
}

fn serve(conn: TcpStream, sh: &Shared) -> io::Result<()> {
    let mut out = conn.try_clone()?;
    let _ = out.set_nodelay(true);
    let mut reader = BufReader::new(conn);
    let mut hello = String::new();
    (&mut reader).take(HELLO_MAX).read_line(&mut hello)?;
    let mut words = hello.split_whitespace();
    if words.next() != Some(sh.magic.as_str()) || words.next() != Some("1") || words.next() != Some(sh.token.as_str()) {
        return Ok(());
    }
    sh.clients.fetch_add(1, Ordering::Relaxed);
    let _connected = Connected(sh);
    (sh.wake)();
    out.write_all(format!("ok {W} {H}\n").as_bytes())?;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || sh.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match line.trim() {
            "text" | "shot" => {
                let want = sh.sent.load(Ordering::Relaxed);
                let snap = lock(&sh.snap);
                let seen = snap.generation;
                (sh.wake)();
                let (snap, _) = sh.drawn.wait_timeout_while(snap, SETTLE, |s| s.done < want || s.generation == seen).unwrap_or_else(|e| e.into_inner());
                let msg = if line.trim() == "text" { message(b'T', snap.text.as_bytes()) } else { frame(&snap.px) };
                drop(snap);
                out.write_all(&msg)?;
            }
            l => {
                if let Some(k) = l.strip_prefix("key ").and_then(Key::parse) {
                    sh.sent.fetch_add(1, Ordering::Relaxed);
                    let _ = lock(&sh.keys).send(k);
                    (sh.wake)();
                }
            }
        }
    }
}

pub struct Client {
    out: TcpStream,
    reader: BufReader<TcpStream>,
}

impl Client {
    pub fn connect(addr: impl ToSocketAddrs, magic: &str, token: &str) -> io::Result<Client> {
        let addr = addr.to_socket_addrs()?.find(|a| a.is_ipv4()).ok_or_else(|| io::Error::other("no IPv4 address"))?;
        let conn = TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
        conn.set_nodelay(true)?;
        conn.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut out = conn.try_clone()?;
        out.write_all(format!("{magic} 1 {token}\n").as_bytes())?;
        let mut reader = BufReader::new(conn);
        let mut reply = String::new();
        reader.read_line(&mut reply)?;
        if !reply.starts_with("ok ") {
            return Err(io::Error::other("the bridge refused the token"));
        }
        Ok(Client { out, reader })
    }

    pub fn key(&mut self, k: Key) -> io::Result<()> {
        self.out.write_all(format!("key {}\n", k.name()).as_bytes())
    }

    /// The screen as 40x10 text, ">" marking the selection.
    pub fn text(&mut self) -> io::Result<String> {
        self.out.write_all(b"text\n")?;
        let mut head = [0u8; 5];
        self.reader.read_exact(&mut head)?;
        let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if head[0] != b'T' || len > 1 << 20 {
            return Err(io::Error::other("bad reply"));
        }
        let mut body = vec![0; len];
        self.reader.read_exact(&mut body)?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    pub fn shot(&mut self) -> io::Result<Canvas> {
        self.out.write_all(b"shot\n")?;
        let mut head = [0u8; 5];
        self.reader.read_exact(&mut head)?;
        let (y0, n) = (u16::from_le_bytes([head[1], head[2]]) as usize, u16::from_le_bytes([head[3], head[4]]) as usize);
        if head[0] != b'F' || y0 + n > H as usize {
            return Err(io::Error::other("bad reply"));
        }
        let mut body = vec![0u8; n * W as usize * 2];
        self.reader.read_exact(&mut body)?;
        let mut c = Canvas::new();
        for (i, b) in body.as_chunks::<2>().0.iter().enumerate() {
            c.px[y0 * W as usize + i] = u16::from_le_bytes([b[0], b[1]]);
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Rgb;

    #[test]
    fn keys_in_and_screen_out_over_loopback() {
        let mut server = Server::start("127.0.0.1:0", "test", "0123456789abcdef".into(), || {}).unwrap();
        let addr = server.addr();
        assert!(Client::connect(addr, "test", "wrong").and_then(|mut c| c.text()).is_err());
        let client = std::thread::spawn(move || {
            let mut c = Client::connect(addr, "test", "0123456789abcdef").unwrap();
            c.key(Key::Enter).unwrap();
            c.key(Key::Char('x')).unwrap();
            let text = c.text().unwrap();
            let shot = c.shot().unwrap();
            (text, shot)
        });
        let mut got = Vec::new();
        let mut canvas = Canvas::new();
        let t0 = std::time::Instant::now();
        while got.len() < 2 && t0.elapsed() < Duration::from_secs(5) {
            got.extend(server.keys());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got, vec![Key::Enter, Key::Char('x')]);
        canvas.fill(0, 20, W, 4, Rgb(255, 0, 0));
        while !client.is_finished() {
            server.publish(&canvas, || "after two keys".into());
            std::thread::sleep(Duration::from_millis(5));
        }
        let (text, shot) = client.join().unwrap();
        assert_eq!(text, "after two keys");
        assert_eq!(shot.px[(21 * W) as usize], Rgb(255, 0, 0).to565());
    }

    #[test]
    fn the_token_is_made_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("pupin-ui-token-{}", std::process::id()));
        let t = token(&dir).unwrap();
        assert_eq!(t.len(), 32);
        assert_eq!(token(&dir).unwrap(), t);
        let _ = std::fs::remove_dir_all(dir);
    }
}
