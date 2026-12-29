//! The daemon's side of a WebSocket that may be compressed.
//!
//! With `?deflate=1` every JSON frame goes out as a binary message. All of them
//! together are one raw deflate stream (like `/app/v1/stream` of the gateway),
//! so a frame is packed with what the earlier ones said: most of a small one is
//! names of fields. Each message can be read in full once it is there, and its
//! text ends with a newline, which no frame contains, for a client that
//! inflates a stream and does not see where a message ends.

use axum::Error;
use axum::extract::ws::{Message, WebSocket};
use flate2::{Compress, Compression, FlushCompress};

pub struct Wire {
    socket: WebSocket,
    deflate: Option<Compress>,
}

impl Wire {
    pub fn new(socket: WebSocket, deflate: bool) -> Self {
        Self {
            socket,
            deflate: deflate.then(|| Compress::new(Compression::default(), false)),
        }
    }

    pub async fn send(&mut self, message: Message) -> Result<(), Error> {
        let message = match (message, &mut self.deflate) {
            (Message::Text(text), Some(deflate)) => {
                let line = [text.as_bytes(), b"\n"].concat();
                Message::Binary(squeeze(deflate, &line).into())
            }
            (message, _) => message,
        };
        self.socket.send(message).await
    }

    pub async fn recv(&mut self) -> Option<Result<Message, Error>> {
        self.socket.recv().await
    }
}

/// Up to a point from which the other side can read all of it.
fn squeeze(deflate: &mut Compress, mut from: &[u8]) -> Vec<u8> {
    let mut to = Vec::with_capacity(from.len() / 3 + 64);
    loop {
        let before = deflate.total_in();
        // Only a state it cannot get into is an error
        let _ = deflate.compress_vec(from, &mut to, FlushCompress::Sync);
        from = &from[(deflate.total_in() - before) as usize..];
        if from.is_empty() && to.len() < to.capacity() {
            return to;
        }
        to.reserve(to.len().max(64));
    }
}

#[cfg(test)]
mod tests {
    use flate2::{Decompress, FlushDecompress};

    use super::*;

    #[test]
    fn each_message_reads_in_full_and_later_ones_get_small() {
        let mut deflate = Compress::new(Compression::default(), false);
        let mut inflate = Decompress::new(false);
        let mut sizes = Vec::new();
        for n in 0..20 {
            let text = format!(
                r#"{{"type":"session.updated","session":{{"id":"claude:{n}","state":"working","tokens":{}}}}}"#,
                n * 731
            );
            let packed = squeeze(&mut deflate, text.as_bytes());
            let mut out = Vec::with_capacity(text.len() * 2);
            inflate
                .decompress_vec(&packed, &mut out, FlushDecompress::Sync)
                .unwrap();
            assert_eq!(out, text.as_bytes());
            sizes.push(packed.len());
        }
        assert!(sizes[19] * 2 < sizes[0], "{sizes:?}");
    }

    #[test]
    fn a_frame_that_does_not_compress_is_whole() {
        // Longer than the first guess at the size of the output
        let mut x = 1u32;
        let noise: Vec<u8> = (0..100_000)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        let packed = squeeze(&mut Compress::new(Compression::default(), false), &noise);
        let mut out = Vec::with_capacity(noise.len() + 1);
        Decompress::new(false)
            .decompress_vec(&packed, &mut out, FlushDecompress::Sync)
            .unwrap();
        assert!(out == noise);
    }
}
