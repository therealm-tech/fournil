//! The connections of the broker's server, so many at most from one address: a run that opens more,
//! or sends nothing on them, keeps none from the others.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use axum::serve::Listener;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};

/// The connections a replica holds from one address, each of which carries one request at a time.
/// The loopback has no such limit: every run of the host's processes comes from there.
pub const MAX_CONNECTIONS_PER_SOURCE: usize = 64;

type Sources = Arc<Mutex<HashMap<IpAddr, usize>>>;

pub struct FairListener {
    listener: TcpListener,
    sources: Sources,
    most: usize,
}

impl FairListener {
    pub fn new(listener: TcpListener) -> Self {
        Self {
            listener,
            sources: Sources::default(),
            most: MAX_CONNECTIONS_PER_SOURCE,
        }
    }
}

/// The place of one connection among those of its address.
struct Place {
    sources: Sources,
    source: IpAddr,
}

impl Place {
    /// `None` when `source` already holds `most` connections.
    fn take(sources: &Sources, source: IpAddr, most: usize) -> Option<Self> {
        let source = source.to_canonical();
        let mut held = sources.lock().unwrap_or_else(PoisonError::into_inner);
        let count = held.entry(source).or_default();
        if *count >= most && !source.is_loopback() {
            return None;
        }
        *count += 1;
        Some(Self {
            sources: sources.clone(),
            source,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut held = self.sources.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = held.get_mut(&self.source) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.source);
            }
        }
    }
}

pub struct Connection {
    stream: TcpStream,
    _place: Place,
}

impl Listener for FairListener {
    type Io = Connection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, address) = Listener::accept(&mut self.listener).await;
            if let Some(place) = Place::take(&self.sources, address.ip(), self.most) {
                let connection = Connection {
                    stream,
                    _place: place,
                };
                return (connection, address);
            }
            tracing::debug!(source = %address.ip(), "connection refused: too many from there");
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1));
    const OTHER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 2));

    #[test]
    fn holds_so_many_connections_from_one_address() {
        let sources = Sources::default();

        let held = [RUN, RUN, RUN, OTHER].map(|source| Place::take(&sources, source, 2));

        assert_eq!(
            held.each_ref().map(Option::is_some),
            [true, true, false, true]
        );
    }

    #[test]
    fn takes_another_connection_once_one_closed() {
        let sources = Sources::default();
        drop(Place::take(&sources, RUN, 1));

        let taken = Place::take(&sources, RUN, 1);

        assert!(taken.is_some());
    }

    #[test]
    fn sets_the_loopback_no_limit() {
        let sources = Sources::default();
        let loopback = IpAddr::from([127, 0, 0, 1]);

        let held = [loopback; 3].map(|source| Place::take(&sources, source, 1));

        assert!(held.iter().all(Option::is_some));
    }
}
