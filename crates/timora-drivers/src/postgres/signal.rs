//! Asks the server to stop what a connection runs.
//!
//! That goes over a connection of its own, and the server closes it once it has passed the
//! request on. The library does not wait for that. A request that is still on its way can
//! then stop the next statement instead, so this waits, as `psql` does.

use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll, ready},
};

use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};
use tokio_postgres::CancelToken;

use super::tls::Tls;

/// Where a connection leads. The name of a server can belong to several, and only the
/// one with the connection can stop it.
#[derive(Clone)]
pub(super) struct Server {
    pub address: SocketAddr,
    /// The name in its certificate.
    pub host: String,
    pub tls: Tls,
}

impl Server {
    /// Returns when the server has handled it, whether anything was running or not.
    /// `false` if it could not be sent.
    pub async fn stop(&self, token: &CancelToken) -> bool {
        let Ok(tls) = self.tls.connect_to(&self.host) else {
            return false;
        };
        let Ok(socket) = TcpStream::connect(self.address).await else {
            return false;
        };
        let socket = UntilClosed {
            socket,
            has_ended: false,
        };
        token.cancel_query_raw(socket, tls).await.is_ok()
    }
}

/// Its end is reached when the other side has closed it too. The library ends it after
/// it has sent the request, below any encryption.
struct UntilClosed {
    socket: TcpStream,
    /// Whether this side has said that it is done.
    has_ended: bool,
}

impl AsyncRead for UntilClosed {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_read(cx, buffer)
    }
}

impl AsyncWrite for UntilClosed {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.socket).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // An error means that the server has closed it already.
        if !self.has_ended {
            let _ = ready!(Pin::new(&mut self.socket).poll_shutdown(cx));
            self.has_ended = true;
        }
        loop {
            let mut bytes = [0; 256];
            let mut buffer = ReadBuf::new(&mut bytes);
            let read = ready!(Pin::new(&mut self.socket).poll_read(cx, &mut buffer));
            if read.is_err() || buffer.filled().is_empty() {
                return Poll::Ready(Ok(()));
            }
        }
    }
}
