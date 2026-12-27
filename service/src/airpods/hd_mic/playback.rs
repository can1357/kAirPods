// SPDX-License-Identifier: GPL-3.0-or-later
//! Some AirPods silence one ear after HD capture stops. Briefly restart just
//! their active A2DP transport, as in librepods-org/librepods#888.

use std::{io, time::Duration};

use bluer::Address;
use log::{debug, info, warn};
use serde_json::Value;
use tokio::{process::Command, time};

fn active_sink(sinks: &[Value], address: Address) -> Option<u64> {
   let address = address.to_string();
   sinks.iter().find_map(|sink| {
      let props = &sink["properties"];
      if sink["state"] == "RUNNING"
         && props["api.bluez5.profile"] == "a2dp-sink"
         && props["api.bluez5.address"]
            .as_str()?
            .eq_ignore_ascii_case(&address)
      {
         sink["index"].as_u64()
      } else {
         None
      }
   })
}

async fn pactl(args: &[&str]) -> io::Result<Vec<u8>> {
   let output = time::timeout(
      Duration::from_secs(2),
      Command::new("pactl")
         .env("LC_ALL", "C")
         .args(args)
         .kill_on_drop(true)
         .output(),
   )
   .await??;
   if !output.status.success() {
      return Err(io::Error::other(format!(
         "pactl exited with {}",
         output.status
      )));
   }
   Ok(output.stdout)
}

pub(super) async fn after_stop(address: Address) {
   // Allow the firmware to finish STOP and the media player to resume.
   time::sleep(Duration::from_millis(800)).await;
   let sinks = match pactl(&["--format=json", "list", "sinks"]).await {
      Ok(data) => data,
      Err(e) => {
         debug!("Skipping A2DP recovery: {e}");
         return;
      },
   };
   let Ok(sinks) = serde_json::from_slice::<Vec<Value>>(&sinks) else {
      return;
   };
   let Some(index) = active_sink(&sinks, address) else {
      return;
   };

   // Once suspension starts, a new capture or disconnect must not cancel resume.
   tokio::spawn(async move {
      let id = index.to_string();
      let suspended = pactl(&["suspend-sink", &id, "1"]).await;
      if suspended.is_ok() {
         time::sleep(Duration::from_millis(400)).await;
      }
      // Even a timed-out request may have reached the server.
      if let Err(e) = pactl(&["suspend-sink", &id, "0"]).await {
         warn!("Could not resume AirPods output {id}: {e}");
      } else if suspended.is_ok() {
         info!("Restarted AirPods A2DP output {id} after HD microphone stop");
      }
   });
}

#[cfg(test)]
mod tests {
   use super::*;
   use serde_json::json;

   #[test]
   fn only_the_recording_pairs_running_a2dp_sink_qualifies() {
      let address = Address::default();
      let sink = |id, mac: &str, state: &str, profile: &str| {
         json!({
            "index": id, "state": state, "properties": {
               "api.bluez5.address": mac, "api.bluez5.profile": profile,
            }
         })
      };
      let mac = address.to_string();
      let mut sinks = vec![
         json!({"index": 1, "state": "RUNNING"}),
         sink(2, "11:22:33:44:55:66", "RUNNING", "a2dp-sink"),
         sink(3, &mac, "RUNNING", "headset-head-unit"),
         sink(4, &mac, "IDLE", "a2dp-sink"),
         sink(5, &mac, "SUSPENDED", "a2dp-sink"),
      ];
      assert_eq!(active_sink(&sinks, address), None);
      sinks.push(sink(6, &mac, "RUNNING", "a2dp-sink"));
      assert_eq!(active_sink(&sinks, address), Some(6));
   }
}
