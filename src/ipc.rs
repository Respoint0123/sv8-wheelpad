//! Non-blocking Unix-socket JSONL server.
//!
//! The input loop must never wait for a graphical client.  Reads are drained
//! only when poll reports readiness; writes are queued and drained
//! opportunistically.  A client that refuses to consume broadcasts is
//! disconnected once its queue crosses a hard bound.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use tracing::{debug, warn};

use crate::error::{Error, Result};

const MAX_CLIENTS: usize = 64;
const MAX_READ_BUFFER: usize = 64 * 1024;
const MAX_WRITE_BUFFER: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub struct ClientCommand {
    pub client_id: u64,
    pub line: String,
}

#[derive(Clone, Copy, Debug)]
pub struct ClientPollInfo {
    pub client_id: u64,
    pub fd: RawFd,
    pub wants_write: bool,
}

struct Client {
    stream: UnixStream,
    read_buffer: Vec<u8>,
    write_buffer: Vec<u8>,
    write_offset: usize,
}

impl Client {
    fn new(stream: UnixStream) -> std::io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            read_buffer: Vec::new(),
            write_buffer: Vec::new(),
            write_offset: 0,
        })
    }

    fn queued_bytes(&self) -> usize {
        self.write_buffer.len().saturating_sub(self.write_offset)
    }
}

pub struct IpcServer {
    listener: UnixListener,
    path: PathBuf,
    clients: HashMap<u64, Client>,
    next_client_id: u64,
    commands: Vec<ClientCommand>,
}

impl IpcServer {
    pub fn bind(path: &Path) -> Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|source| Error::Ipc {
                path: path.to_path_buf(),
                source,
            })?;
        }
        match std::fs::remove_file(path) {
            Ok(()) => debug!(path = %path.display(), "removed stale IPC socket"),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(source) => {
                return Err(Error::Ipc {
                    path: path.to_path_buf(),
                    source,
                });
            }
        }

        let listener = UnixListener::bind(path).map_err(|source| Error::Ipc {
            path: path.to_path_buf(),
            source,
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|source| Error::Ipc {
                path: path.to_path_buf(),
                source,
            })?;

        Ok(Self {
            listener,
            path: path.to_path_buf(),
            clients: HashMap::new(),
            next_client_id: 1,
            commands: Vec::new(),
        })
    }

    pub fn listener_fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    pub fn client_poll_info(&self) -> Vec<ClientPollInfo> {
        self.clients
            .iter()
            .map(|(id, client)| ClientPollInfo {
                client_id: *id,
                fd: client.stream.as_raw_fd(),
                wants_write: client.queued_bytes() > 0,
            })
            .collect()
    }

    pub fn accept_pending(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.clients.len() >= MAX_CLIENTS {
                        drop(stream);
                        continue;
                    }
                    match Client::new(stream) {
                        Ok(client) => {
                            let id = self.next_client_id;
                            self.next_client_id = self.next_client_id.wrapping_add(1);
                            self.clients.insert(id, client);
                            debug!(client_id = id, "IPC client connected");
                        }
                        Err(error) => warn!(%error, "cannot configure IPC client"),
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => {
                    warn!(%error, "IPC accept failed");
                    break;
                }
            }
        }
    }

    /// Drain one readable client.  Complete JSONL lines are queued in
    /// [`Self::take_commands`].
    pub fn read_client(&mut self, id: u64) {
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        let mut scratch = [0_u8; 8192];
        loop {
            match client.stream.read(&mut scratch) {
                Ok(0) => {
                    self.disconnect(id);
                    return;
                }
                Ok(count) => client.read_buffer.extend_from_slice(&scratch[..count]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => {
                    debug!(client_id = id, %error, "IPC client read failed");
                    self.disconnect(id);
                    return;
                }
            }
        }

        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        while let Some(newline) = client.read_buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = client.read_buffer.drain(..=newline).collect();
            let line = String::from_utf8_lossy(&line).trim().to_string();
            if !line.is_empty() {
                self.commands.push(ClientCommand {
                    client_id: id,
                    line,
                });
            }
        }
        if client.read_buffer.len() > MAX_READ_BUFFER {
            warn!(client_id = id, "IPC client sent an oversized line");
            self.disconnect(id);
        }
    }

    pub fn take_commands(&mut self) -> Vec<ClientCommand> {
        std::mem::take(&mut self.commands)
    }

    pub fn send_response(&mut self, id: u64, response: &str) {
        if !response.ends_with('\n') {
            self.queue(id, response.as_bytes());
            self.queue(id, b"\n");
        } else {
            self.queue(id, response.as_bytes());
        }
        self.flush_client(id);
    }

    /// Broadcast one already-serialized JSON line (with or without newline).
    pub fn broadcast(&mut self, line: &str) {
        if self.clients.is_empty() {
            return;
        }
        let ids: Vec<u64> = self.clients.keys().copied().collect();
        for id in ids {
            if !line.ends_with('\n') {
                self.queue(id, line.as_bytes());
                self.queue(id, b"\n");
            } else {
                self.queue(id, line.as_bytes());
            }
            self.flush_client(id);
        }
    }

    pub fn flush_client(&mut self, id: u64) {
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        while client.write_offset < client.write_buffer.len() {
            match client
                .stream
                .write(&client.write_buffer[client.write_offset..])
            {
                Ok(0) => {
                    self.disconnect(id);
                    return;
                }
                Ok(count) => client.write_offset += count,
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => {
                    debug!(client_id = id, %error, "IPC client write failed");
                    self.disconnect(id);
                    return;
                }
            }
        }
        client.write_buffer.clear();
        client.write_offset = 0;
    }

    pub fn disconnect(&mut self, id: u64) {
        if self.clients.remove(&id).is_some() {
            debug!(client_id = id, "IPC client disconnected");
        }
    }

    fn queue(&mut self, id: u64, bytes: &[u8]) {
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        if client.queued_bytes() + bytes.len() > MAX_WRITE_BUFFER {
            warn!(client_id = id, "IPC client is too slow; disconnecting");
            self.disconnect(id);
            return;
        }
        client.write_buffer.extend_from_slice(bytes);
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
