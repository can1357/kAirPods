// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end test with a private PipeWire server, a mock L2CAP sender
//! and no Bluetooth hardware. See tests/hd-mic.sh.

use super::*;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};

fn runtime() -> PathBuf {
   PathBuf::from(std::env::var_os("PIPEWIRE_RUNTIME_DIR").unwrap())
}

async fn consumer(mic: &str, name: &str) -> Child {
   let child = Command::new(runtime().join("recorder"))
      .arg(name)
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .kill_on_drop(true)
      .spawn()
      .unwrap();
   let input = port("-i", name).await;
   assert!(
      Command::new("pw-link")
         .args([mic, &input])
         .status()
         .await
         .unwrap()
         .success()
   );
   child
}

async fn active(child: &mut Child, active: bool) {
   child
      .stdin
      .as_mut()
      .unwrap()
      .write_u8(if active { b'1' } else { b'0' })
      .await
      .unwrap();
}

async fn port(flag: &str, prefix: &str) -> String {
   for _ in 0..50 {
      let output = Command::new("pw-link").arg(flag).output().await.unwrap();
      let ports = String::from_utf8(output.stdout).unwrap();
      if let Some(port) = ports.lines().find(|line| line.starts_with(prefix)) {
         return port.to_owned();
      }
      time::sleep(Duration::from_millis(40)).await;
   }
   panic!("Missing PipeWire port for {prefix}");
}

async fn expect_command(commands: &mut mpsc::Receiver<Packet>, expected: &[u8]) {
   let packet = time::timeout(Duration::from_secs(4), commands.recv())
      .await
      .unwrap()
      .unwrap();
   assert_eq!(packet.as_slice(), expected);
}

const RESTART: &str = "suspend-sink 42 1\nsuspend-sink 42 0\n";

async fn expect_restarts(count: usize) {
   let expected = RESTART.repeat(count);
   let path = runtime().join("playback.log");
   time::timeout(Duration::from_secs(3), async {
      while std::fs::read_to_string(&path).unwrap_or_default() != expected {
         time::sleep(Duration::from_millis(25)).await;
      }
   })
   .await
   .expect("unexpected A2DP recovery commands");
}

#[tokio::test]
#[ignore = "run tests/hd-mic.sh to isolate the audio graph"]
async fn private_pipewire() {
   assert_eq!(
      std::env::var("PIPEWIRE_REMOTE").as_deref(),
      Ok("kairpods-test")
   );
   let (sender, mut commands) = L2CapSender::mock();
   let mut tasks = JoinSet::new();
   let (battery, ready) = watch::channel(());
   let mic = Microphone::new(
      &mut tasks,
      sender,
      Address::default(),
      "Test AirPods",
      ready,
   );
   battery.send(()).unwrap();
   let output = port("-o", "kairpods_hd_mic.").await;
   assert!(commands.try_recv().is_err());
   let mut first = consumer(&output, "first").await;
   assert!(
      time::timeout(Duration::from_millis(200), commands.recv())
         .await
         .is_err()
   );
   active(&mut first, true).await;
   expect_command(&mut commands, START).await;
   let mut second = consumer(&output, "second").await;
   active(&mut second, true).await;
   let pcm = second.stdout.as_mut().unwrap();
   let timeout = Duration::from_secs(2);
   assert_eq!(
      time::timeout(timeout, pcm.read_u8())
         .await
         .unwrap()
         .unwrap(),
      0
   );
   active(&mut first, false).await;

   // The remaining active consumer still gets the decoded 16 kHz signal.
   time::timeout(timeout, async {
      loop {
         mic.audio(Packet::from_slice(FIXTURE));
         if pcm.read_u8().await.unwrap() == 1 {
            break;
         }
      }
   })
   .await
   .expect("no decoded audio");
   active(&mut second, false).await;
   // Delayed frames during the STOP grace period must not reach the next client.
   time::sleep(Duration::from_millis(250)).await;
   for _ in 0..3 {
      mic.audio(Packet::from_slice(FIXTURE));
   }
   expect_command(&mut commands, STOP).await;
   // After a real stop, restart only the mock headset and leave it resumed.
   expect_restarts(1).await;
   // Reopening shortly after another STOP must cancel the pending restart.
   active(&mut first, true).await;
   expect_command(&mut commands, START).await;
   // Exit without pausing. The playback driver keeps the unlinked source running.
   second.kill().await.unwrap();
   first.kill().await.unwrap();
   time::timeout(
      Duration::from_millis(2750),
      expect_command(&mut commands, STOP),
   )
   .await
   .expect("the last recorder exited but the HD mic is still capturing");

   // No decoded frames. Retry once in place, then stop the silent source.
   let mut stalled = consumer(&output, "stalled").await;
   active(&mut stalled, true).await;
   expect_command(&mut commands, START).await;
   let mut buffers = [0; 8];
   time::timeout(
      timeout,
      stalled.stdout.as_mut().unwrap().read_exact(&mut buffers),
   )
   .await
   .unwrap()
   .unwrap();
   assert_eq!(buffers, [0; 8], "received audio from a paused session");
   expect_command(&mut commands, STOP).await;
   expect_command(&mut commands, START).await;
   expect_command(&mut commands, STOP).await;
   // Neither the quick reopen nor the automatic STOP/START retry interrupted audio.
   assert_eq!(
      std::fs::read_to_string(runtime().join("playback.log")).unwrap(),
      RESTART
   );
   time::timeout(timeout, tasks.join_next())
      .await
      .unwrap()
      .unwrap()
      .unwrap();
   expect_restarts(2).await;
   stalled.kill().await.unwrap();
   for _ in 0..50 {
      let ports = Command::new("pw-link").arg("-o").output().await.unwrap();
      if ports.status.success() && !String::from_utf8_lossy(&ports.stdout).contains(&output) {
         return;
      }
      time::sleep(Duration::from_millis(40)).await;
   }
   panic!("Source still published after capture failed");
}

// SPDX-FileCopyrightText: 2024 EarPort Contributors
// From Anoryth/earport daemon/tests/mic_audio_fixture.h at d77e0d30c9deeca5.
// Four near-silent AAC-ELD frames from AirPods Pro 2 USB-C, synthetic timestamps.
const FIXTURE: &[u8] = &[
   0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x01, 0x00, 0x49, 0x01, 0x58, 0x00, 0x01, 0x00, 0x43, 0x01,
   0x18, 0x4B, 0x00, 0xF8, 0xBE, 0x04, 0x00, 0x00, 0x00, 0x00, 0x4B, 0x7C, 0x6A, 0x90, 0xD1, 0x30,
   0xBD, 0x98, 0x26, 0xD1, 0x24, 0xE6, 0x42, 0x95, 0x2B, 0x87, 0xBD, 0x0B, 0xA1, 0xF1, 0xDB, 0xDD,
   0x7F, 0x44, 0xF8, 0x12, 0x95, 0x44, 0xBA, 0x36, 0x6D, 0x9F, 0x7A, 0x3E, 0x11, 0x3A, 0xCF, 0x5A,
   0xA5, 0x24, 0x54, 0x1E, 0xCB, 0xF6, 0x0D, 0x92, 0x45, 0xEE, 0x2F, 0x92, 0x57, 0x30, 0xA3, 0xA1,
   0xCA, 0xD2, 0x20, 0xD7, 0x42, 0x05, 0xA2, 0x2E, 0x51, 0x53, 0x14, 0xF3, 0x90, 0x39, 0x5D, 0x42,
   0x94, 0x42, 0x26, 0xB0, 0xF2, 0x00, 0xE0, 0x01, 0x00, 0x00, 0x4B, 0x80, 0x6A, 0x94, 0xC5, 0x45,
   0x08, 0x5F, 0x5A, 0xDD, 0x54, 0x9A, 0xEE, 0xE6, 0x22, 0xAA, 0x52, 0x19, 0xC3, 0x5B, 0xAA, 0xEF,
   0xD5, 0x5C, 0xC0, 0xEA, 0xF8, 0xE6, 0xAA, 0xCA, 0x18, 0x56, 0xD2, 0x44, 0x6C, 0x9A, 0xD0, 0x86,
   0x08, 0x8A, 0x59, 0x68, 0x2B, 0x7B, 0x03, 0x08, 0x27, 0x3F, 0x9B, 0xC0, 0x07, 0x40, 0xC6, 0xC9,
   0x96, 0xB8, 0xEF, 0x91, 0x72, 0xDE, 0x3D, 0xC8, 0x3B, 0x45, 0x15, 0xE5, 0x19, 0xF5, 0xFA, 0x9C,
   0x5E, 0xFF, 0xCA, 0x0D, 0xB3, 0x30, 0xC0, 0x03, 0x00, 0x00, 0x4D, 0x7B, 0x6A, 0x94, 0xCF, 0x30,
   0xB8, 0xB9, 0xCE, 0x69, 0x7C, 0xEA, 0xA5, 0x00, 0x94, 0xDF, 0x0F, 0xAD, 0x8B, 0xCB, 0x64, 0x64,
   0xAD, 0xCF, 0xFF, 0x6C, 0x9A, 0x55, 0x89, 0xC9, 0x5E, 0xBD, 0xF6, 0xF6, 0x60, 0x45, 0xE9, 0x1B,
   0x20, 0xC7, 0xBC, 0x36, 0x4A, 0xF7, 0x14, 0x47, 0x2E, 0x01, 0x74, 0x89, 0x71, 0x4F, 0x0D, 0x70,
   0x31, 0xC8, 0x70, 0x2B, 0x28, 0x44, 0x34, 0x05, 0xA4, 0x18, 0x34, 0x9B, 0x99, 0x68, 0x19, 0x51,
   0xAD, 0x24, 0x54, 0xD8, 0xAE, 0xB1, 0xDD, 0x00, 0xA0, 0x05, 0x00, 0x00, 0x4E, 0x79, 0x6A, 0x90,
   0xD1, 0x10, 0xB5, 0x45, 0x55, 0xEE, 0xE5, 0x4B, 0xDD, 0xD2, 0x51, 0x4C, 0xE1, 0xD1, 0xF6, 0xA0,
   0x7D, 0x4F, 0x48, 0xD2, 0xE7, 0x9A, 0x55, 0xE5, 0x64, 0xD3, 0x27, 0x9A, 0x25, 0x1C, 0xE5, 0x3B,
   0xCB, 0x2D, 0x3B, 0xB3, 0x90, 0x6F, 0xA2, 0xA3, 0xC0, 0xE7, 0x40, 0xA2, 0x61, 0x5C, 0xF5, 0x20,
   0x48, 0xB1, 0x5C, 0xF7, 0xC8, 0x46, 0x74, 0xD8, 0x4B, 0x44, 0xAA, 0x2C, 0x53, 0x50, 0x4A, 0x59,
   0x5A, 0xCB, 0x11, 0x91, 0xDD, 0x13, 0xCC, 0x22, 0xE4, 0x79, 0x80,
];
