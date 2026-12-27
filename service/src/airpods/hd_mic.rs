// SPDX-License-Identifier: GPL-3.0-or-later
//! On-demand microphone over the existing AAP connection. Protocol from
//! LibrePods PR #655 and EarPort's daemon/src/aap_protocol.c.

use std::{
   ffi::{CString, c_char, c_int},
   io,
   os::fd::AsRawFd,
   thread,
   time::Duration,
};

use bluer::Address;
use futures::{
   FutureExt,
   future::{Fuse, FusedFuture},
};
use log::{debug, warn};
use socket2::{Domain, SockRef, Socket, Type};
use tokio::{
   io::AsyncReadExt,
   net::UnixStream,
   sync::{mpsc, watch},
   task::JoinSet,
   time,
};

use crate::bluetooth::l2cap::{L2CapSender, Packet};

mod playback;

const START: &[u8] = &[
   0x04, 0, 0x04, 0, 0x58, 0, 0, 0, 9, 0, 0, 1, 0x82, 0, 0, 0, 4, 0x96, 0,
];
const STOP: &[u8] = &[0x04, 0, 0x04, 0, 0x58, 0, 0, 0, 2, 0, 3, 1];
const AUDIO: &[u8] = b"\x04\x00\x04\x00\x58\x00\x01\x00";

/// Each AAP audio packet holds a 22-byte header followed by one or more
/// (timestamp, byte count, AAC-ELD access unit) records.
fn frames(packet: &[u8]) -> impl Iterator<Item = &[u8]> {
   let mut data = packet.get(22..).unwrap_or_default();
   std::iter::from_fn(move || {
      let size = usize::from(*data.get(4)?);
      if size == 0 {
         return None;
      }
      let frame = data.get(5..5 + size)?;
      data = &data[5 + size..];
      Some(frame)
   })
}

pub(super) struct Microphone {
   packets: mpsc::Sender<Packet>,
}

impl Microphone {
   pub(super) fn new(
      tasks: &mut JoinSet<()>,
      sender: L2CapSender,
      address: Address,
      name: &str,
      mut ready: watch::Receiver<()>,
   ) -> Self {
      // Dropping audio on overload is preferable to blocking AAP control packets.
      let (packets, mut rx) = mpsc::channel(4);
      let description = format!("{} (HD)", name.replace('\0', ""));
      tasks.spawn(async move {
         // The AirPods can stall if START precedes the first battery notification.
         if ready.changed().await.is_err() {
            return;
         }
         let mut retry = Duration::from_secs(5);
         while sender.is_connected() && !rx.is_closed() {
            let mut recording = false;
            let result = serve(&sender, address, &description, &mut rx, &mut recording).await;
            // Also terminate capture if PipeWire goes away mid-stream.
            if recording && sender.send(STOP).await.is_err() {
               return;
            }
            match result {
               Ok(()) => return,
               Err(e) => warn!("{address}: HD microphone unavailable: {e}. Retrying in {retry:?}"),
            }
            time::sleep(retry).await;
            retry = (retry * 2).min(Duration::from_secs(60));
         }
      });
      Self { packets }
   }

   pub(super) fn audio(&self, packet: Packet) {
      if packet.starts_with(AUDIO) {
         let _ = self.packets.try_send(packet);
      }
   }
}

unsafe extern "C" {
   fn kairpods_mic_run(fd: c_int, node: *const c_char, description: *const c_char) -> c_int;
}

/// One private, packet-preserving socket pair per headset. No files or
/// persistent PipeWire modules. Dropping the async end wakes the native loop.
fn open_source(address: Address, description: &str) -> io::Result<UnixStream> {
   let (client, worker) = Socket::pair(Domain::UNIX, Type::SEQPACKET, None)?;
   client.set_nonblocking(true)?;
   worker.set_nonblocking(true)?;
   let node = CString::new(format!(
      "kairpods_hd_mic.{}",
      address.to_string().replace(':', "_")
   ))?;
   let description = CString::new(description)?;
   thread::Builder::new()
      .name("kairpods-mic".into())
      .spawn(move || {
         // SAFETY: the worker owns both C strings and the fd for the entire call.
         // The C loop borrows them synchronously and never closes the fd.
         let status =
            unsafe { kairpods_mic_run(worker.as_raw_fd(), node.as_ptr(), description.as_ptr()) };
         if status < 0 {
            debug!("HD microphone worker exited with status {status}");
         }
      })?;
   UnixStream::from_std(client.into())
}

async fn serve(
   sender: &L2CapSender,
   address: Address,
   description: &str,
   packets: &mut mpsc::Receiver<Packet>,
   recording: &mut bool,
) -> crate::error::Result<()> {
   let mut source = open_source(address, description)?;
   let mut recovery = std::pin::pin!(Fuse::terminated());
   loop {
      tokio::select! {
         _ = &mut recovery => {}
         demand = source.read_u8() => {
            let demand = match demand? {
               0 => false,
               1 => true,
               2 => {
                  warn!("{address}: No decoded HD microphone audio after retry. Reconnect to try again.");
                  if !recovery.is_terminated() {
                     recovery.await;
                  }
                  return Ok(());
               }
               _ => return Err(io::Error::other("invalid HD microphone request").into()),
            };
            if demand != *recording {
               // A rapid reopen or the decoder's STOP/START retry cancels pending recovery.
               if demand {
                  recovery.set(Fuse::terminated());
               }
               sender.send(if demand { START } else { STOP }).await?;
               *recording = demand;
               if !demand {
                  recovery.set(playback::after_stop(address).fuse());
               }
            }
         }
         packet = packets.recv() => {
            let Some(packet) = packet else { return Ok(()) };
            if *recording {
               for frame in frames(&packet) {
                  // SEQPACKET sends all or nothing. Never queue stale audio.
                  match SockRef::from(&source).send(frame) {
                     Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                     Err(e) => return Err(e.into()),
                     Ok(_) => (),
                  }
               }
            }
         }
      }
   }
}

#[cfg(test)]
#[path = "hd_mic_test.rs"]
mod integration;

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn packet_with_multiple_frames_and_incomplete_tail() {
      let mut packet = vec![0; 22];
      packet.extend([1, 2, 3, 4, 2, 7, 8, 5, 6, 7, 8, 1, 9, 0, 0, 0, 0, 8, 1]);
      assert_eq!(frames(&packet).collect::<Vec<_>>(), [&[7, 8][..], &[9][..]]);
      for end in 0..29 {
         assert!(frames(&packet[..end]).next().is_none());
      }
   }

   #[test]
   fn empty_or_truncated_frames_do_not_reach_the_decoder() {
      let mut packet = [0; 29];
      assert!(frames(&packet).next().is_none());
      packet[26] = 255;
      assert!(frames(&packet).next().is_none());
   }
}
