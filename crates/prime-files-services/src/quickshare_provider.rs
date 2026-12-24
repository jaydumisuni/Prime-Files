//! Independent Quick Share provider consumer. This MIT module implements only
//! the documented JSON stdio interface; no donor protocol code or libraries.
use prime_files_core::prime_drop::{DropEvent, DropOffer, DropPeer, Visibility};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    time::{Duration, Instant},
};

const PREFIX: &str = "quickshare:";
const IDS: u64 = 1 << 63;
const MAX_LINE: u64 = 256 * 1024;
pub fn owns_peer(id: &str) -> bool {
    id.starts_with(PREFIX)
}
pub fn owns_transfer(id: u64) -> bool {
    id >= IDS
}
pub fn visibility(v: Option<Visibility>) -> Value {
    json!({"op":"visibility","seconds":match v {None=>0,Some(Visibility::Seconds30)=>30,Some(Visibility::Minutes10)=>600,Some(Visibility::Always)=>u32::MAX}})
}
pub fn installed_binary() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let path = std::env::current_exe()
        .ok()?
        .parent()?
        .join("prime-quickshare-provider.exe");
    path.is_file().then_some(path)
}
pub struct ChildLink {
    child: Child,
    input: ChildStdin,
}
impl ChildLink {
    pub fn launch(
        exe: &Path,
        inbox: &Path,
        mut receive: impl FnMut(Option<String>) + Send + 'static,
    ) -> io::Result<Self> {
        if !exe.is_absolute() || !inbox.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Provider and inbox must be absolute",
            ));
        }
        std::fs::create_dir_all(inbox)?;
        let mut cmd = Command::new(exe);
        cmd.arg(inbox)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd.spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("No provider stdin"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("No provider stdout"))?;
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut line = Vec::new();
                match (&mut reader)
                    .take(MAX_LINE + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) | Err(_) => break,
                    Ok(n) if n as u64 > MAX_LINE || !line.ends_with(b"\n") => break,
                    Ok(_) => {
                        let Ok(s) = String::from_utf8(line) else {
                            break;
                        };
                        receive(Some(s));
                    }
                }
            }
            receive(None);
        });
        Ok(Self { child, input })
    }
    pub fn send(&mut self, value: Value) -> io::Result<()> {
        serde_json::to_writer(&mut self.input, &value).map_err(io::Error::other)?;
        self.input.write_all(b"\n")?;
        self.input.flush()
    }
    pub fn stop(&mut self) {
        let _ = self.send(json!({"op":"stop"}));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Drop for ChildLink {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
struct PendingSend {
    peer: DropPeer,
    names: Vec<String>,
}
#[derive(Clone)]
struct Transfer {
    id: u64,
    remote_id: String,
    offer: Option<DropOffer>,
    receiving: bool,
    consent_sent: bool,
}
#[derive(Default)]
pub struct Projection {
    peers: BTreeMap<String, DropPeer>,
    next: u64,
    pending_send: Option<PendingSend>,
    transfers: HashMap<String, Transfer>,
    started: bool,
}
fn strval<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str().filter(|s| !s.is_empty())
}
fn names(v: &Value) -> Vec<String> {
    v.get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}
fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}
impl Projection {
    pub fn peers(&self) -> Vec<DropPeer> {
        self.peers.values().cloned().collect()
    }
    pub fn busy(&self) -> bool {
        self.pending_send.is_some() || !self.transfers.is_empty()
    }
    fn id(&mut self) -> u64 {
        self.next = self.next.saturating_add(1);
        IDS.saturating_add(self.next)
    }
    pub fn send(&mut self, peer: &str, paths: &[PathBuf]) -> Result<Value, String> {
        if !self.started {
            return Err("Quick Share provider not ready".into());
        }
        if self.pending_send.is_some() || self.transfers.values().any(|t| t.offer.is_none()) {
            return Err("Quick Share send already in progress".into());
        }
        let p = self
            .peers
            .get(peer)
            .cloned()
            .ok_or("Quick Share device is no longer nearby")?;
        let native = peer
            .strip_prefix(PREFIX)
            .ok_or("Invalid Quick Share peer")?;
        if paths.is_empty()
            || paths
                .iter()
                .any(|p| !p.is_absolute() || !p.is_file() || p.to_str().is_none())
        {
            return Err("Quick Share requires existing absolute files (not folders)".into());
        }
        self.pending_send = Some(PendingSend {
            peer: p,
            names: paths
                .iter()
                .map(|p| {
                    p.file_name()
                        .unwrap_or(p.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
        });
        Ok(json!({"op":"send","peer":native,"paths":paths}))
    }
    pub fn consent(&mut self, id: u64, accept: bool) -> Option<Value> {
        let t = self
            .transfers
            .values_mut()
            .find(|t| t.id == id && t.offer.is_some() && !t.receiving && !t.consent_sent)?;
        t.consent_sent = true;
        Some(json!({"op":if accept{"accept"}else{"decline"},"transfer":t.remote_id}))
    }
    pub fn reset(&mut self) -> Vec<DropEvent> {
        let mut result = Vec::new();
        for (_, t) in self.transfers.drain() {
            if t.offer.is_some() {
                result.push(DropEvent::OfferDismissed(t.id));
            }
            result.push(DropEvent::Finished {
                transfer: t.id,
                success: false,
            });
        }
        self.peers.clear();
        self.pending_send = None;
        self.started = false;
        result
    }
    pub fn receive(&mut self, line: &str) -> Result<Vec<DropEvent>, String> {
        let v: Value =
            serde_json::from_str(line).map_err(|_| "Malformed Quick Share provider event")?;
        let kind = strval(&v, "event").ok_or("Missing Quick Share provider event")?;
        let mut events = Vec::new();
        match kind {
            "provider_started" => {
                if v.get("version").and_then(Value::as_u64) != Some(1)
                    || strval(&v, "protocol") != Some("quick_share")
                {
                    return Err("Unsupported Quick Share provider protocol".into());
                }
                self.started = true;
                events.push(DropEvent::MobileStatus(
                    "Quick Share · scanning nearby devices".into(),
                ));
            }
            "peer_found" if self.started => {
                let p = v.get("peer").ok_or("Missing peer")?;
                if p.get("present").and_then(Value::as_bool) != Some(true) {
                    return Err("Unverified Quick Share peer".into());
                }
                let id = strval(p, "id").ok_or("Missing peer ID")?;
                let name = strval(p, "name").ok_or("Missing peer name")?;
                if id.parse::<std::net::SocketAddr>().is_err() {
                    return Err("Invalid Quick Share peer ID".into());
                }
                let id = format!("{PREFIX}{id}");
                self.peers.insert(
                    id.clone(),
                    DropPeer {
                        id,
                        name: name.into(),
                        transport: "Quick Share".into(),
                    },
                );
            }
            "peer_gone" => {
                if let Some(id) = strval(&v, "id") {
                    self.peers.remove(&format!("{PREFIX}{id}"));
                }
            }
            "peers_invalidated" => self.peers.clear(),
            "send_queued" if self.started => {
                let Some(p) = self.pending_send.take() else {
                    return Err("Unsolicited Quick Share send receipt".into());
                };
                let rid = strval(&v, "id").ok_or("Missing transfer ID")?;
                if strval(&v, "peer") != p.peer.id.strip_prefix(PREFIX) {
                    return Err("Mismatched Quick Share peer receipt".into());
                }
                let id = self.id();
                self.transfers.insert(
                    rid.into(),
                    Transfer {
                        id,
                        remote_id: rid.into(),
                        offer: None,
                        receiving: false,
                        consent_sent: false,
                    },
                );
                events.push(DropEvent::Sending {
                    transfer: id,
                    peer_id: p.peer.id,
                    peer_name: p.peer.name,
                    names: p.names,
                    total_bytes: 0,
                });
            }
            "transfer" if self.started => {
                let t = v.get("transfer").ok_or("Missing transfer event")?;
                if strval(t, "direction") != Some("LibToFront") {
                    return Ok(events);
                }
                let rid = strval(t, "id").ok_or("Missing transfer ID")?;
                let state = strval(t, "state").unwrap_or_default();
                let empty = Value::Null;
                let meta = t.get("meta").unwrap_or(&empty);
                if state == "WaitingForUserConsent"
                    && strval(t, "rtype") == Some("Inbound")
                    && !self.transfers.contains_key(rid)
                {
                    let Some(source) = meta.get("source").and_then(|s| strval(s, "name")) else {
                        return Ok(events);
                    };
                    let Some(pin) = strval(meta, "pin_code") else {
                        return Ok(events);
                    };
                    let id = self.id();
                    let offer = DropOffer {
                        id,
                        transfer: id,
                        from_id: format!("{PREFIX}{rid}"),
                        from_name: source.into(),
                        names: names(meta),
                        total_bytes: num(meta, "total_bytes"),
                        verification: Some(pin.into()),
                    };
                    self.transfers.insert(
                        rid.into(),
                        Transfer {
                            id,
                            remote_id: rid.into(),
                            offer: Some(offer.clone()),
                            receiving: false,
                            consent_sent: false,
                        },
                    );
                    events.push(DropEvent::Offer(offer));
                }
                if let Some(tr) = self.transfers.get_mut(rid) {
                    if state == "ReceivingFiles" && !tr.receiving {
                        if let Some(o) = tr.offer.clone() {
                            tr.receiving = true;
                            events.push(DropEvent::Receiving(o));
                        }
                    }
                    if let Some(pin) = strval(meta, "pin_code") {
                        events.push(DropEvent::TransferPin {
                            transfer: tr.id,
                            pin: pin.into(),
                        });
                    }
                    if matches!(state, "ReceivingFiles" | "SendingFiles") {
                        events.push(DropEvent::Progress {
                            transfer: tr.id,
                            done: num(meta, "ack_bytes"),
                            total: num(meta, "total_bytes"),
                        });
                    }
                    if matches!(
                        state,
                        "Finished" | "Rejected" | "Cancelled" | "Disconnected"
                    ) {
                        let id = tr.id;
                        if tr.offer.is_some() {
                            events.push(DropEvent::OfferDismissed(id));
                        }
                        events.push(DropEvent::Finished {
                            transfer: id,
                            success: state == "Finished",
                        });
                        self.transfers.remove(rid);
                    }
                }
            }
            "error" => {
                self.pending_send = None;
                events.push(DropEvent::MobileStatus(format!(
                    "Quick Share: {}",
                    strval(&v, "reason").unwrap_or("Provider error")
                )));
            }
            "transfers_invalidated" | "stopped" => {
                events.extend(self.reset());
                events.push(DropEvent::MobileStatus(
                    "Quick Share provider disconnected".into(),
                ));
            }
            "visibility_requested" => {}
            _ => return Err("Unknown or out-of-order Quick Share event".into()),
        }
        Ok(events)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const START: &str = r#"{"event":"provider_started","protocol":"quick_share","version":1}"#;
    const PEER: &str = r#"{"event":"peer_found","peer":{"id":"192.168.1.20:4444","name":"Samsung","present":true}}"#;
    #[test]
    fn visibility_maps_to_actual_provider_values() {
        assert_eq!(visibility(None)["seconds"], 0);
        assert_eq!(visibility(Some(Visibility::Seconds30))["seconds"], 30);
        assert_eq!(visibility(Some(Visibility::Minutes10))["seconds"], 600);
        assert_eq!(visibility(Some(Visibility::Always))["seconds"], u32::MAX);
    }
    #[cfg(unix)]
    #[test]
    fn child_stdio_round_trip_and_graceful_stop() {
        use std::{os::unix::fs::PermissionsExt, sync::mpsc};
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("fixture-provider");
        std::fs::write(
            &exe,
            r#"#!/bin/sh
printf '%s\n' '{"event":"provider_started"}'
while IFS= read -r line; do
  printf '%s\n' "$line"
  case "$line" in *'"stop"'*) exit 0;; esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut link = ChildLink::launch(&exe, dir.path(), move |line| {
            let _ = tx.send(line);
        })
        .unwrap();
        let first = rx.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&first).unwrap()["event"],
            "provider_started"
        );
        link.send(visibility(Some(Visibility::Seconds30))).unwrap();
        let reply = rx.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&reply).unwrap()["seconds"],
            30
        );
        link.stop();
        assert!(link.child.try_wait().unwrap().is_some());
    }
    #[test]
    fn discovery_uses_receipts_only() {
        let mut p = Projection::default();
        assert!(p.peers().is_empty());
        assert!(p.receive(PEER).is_err());
        p.receive(START).unwrap();
        p.receive(PEER).unwrap();
        assert_eq!(p.peers()[0].name, "Samsung");
        p.receive(r#"{"event":"peer_gone","id":"192.168.1.20:4444"}"#)
            .unwrap();
        assert!(p.peers().is_empty());
    }
    #[test]
    fn send_is_correlated_and_progress_is_actual() {
        let mut p = Projection::default();
        p.receive(START).unwrap();
        p.receive(PEER).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x");
        std::fs::write(&path, b"hello").unwrap();
        assert!(p.send("quickshare:unknown", &[path.clone()]).is_err());
        let command = p.send("quickshare:192.168.1.20:4444", &[path]).unwrap();
        assert_eq!(command["op"], "send");
        let ev = p
            .receive(r#"{"event":"send_queued","id":"out-1","peer":"192.168.1.20:4444"}"#)
            .unwrap();
        let DropEvent::Sending { transfer, .. } = ev[0] else {
            panic!()
        };
        assert!(owns_transfer(transfer));
        let ev=p.receive(r#"{"event":"transfer","transfer":{"direction":"LibToFront","id":"out-1","state":"SendingFiles","meta":{"total_bytes":5,"ack_bytes":3}}}"#).unwrap();
        assert_eq!(
            ev,
            vec![DropEvent::Progress {
                transfer,
                done: 3,
                total: 5
            }]
        );
        let ev=p.receive(r#"{"event":"transfer","transfer":{"direction":"LibToFront","id":"out-1","state":"Finished"}}"#).unwrap();
        assert_eq!(
            ev,
            vec![DropEvent::Finished {
                transfer,
                success: true
            }]
        );
        assert!(!p.busy());
    }
    #[test]
    fn incoming_consent_requires_pin_and_actual_offer() {
        let mut p = Projection::default();
        p.receive(START).unwrap();
        assert!(p.consent(IDS, true).is_none());
        let ev=p.receive(r#"{"event":"transfer","transfer":{"direction":"LibToFront","rtype":"Inbound","id":"incoming-1","state":"WaitingForUserConsent","meta":{"source":{"name":"Phone"},"files":["a"],"pin_code":"1234","total_bytes":10}}}"#).unwrap();
        let DropEvent::Offer(o) = &ev[0] else {
            panic!()
        };
        assert_eq!(o.verification.as_deref(), Some("1234"));
        assert_eq!(p.consent(o.id, false).unwrap()["op"], "decline");
        let ev=p.receive(r#"{"event":"transfer","transfer":{"direction":"LibToFront","id":"incoming-1","state":"ReceivingFiles","meta":{"ack_bytes":3,"total_bytes":10}}}"#).unwrap();
        assert!(ev.iter().any(|e| matches!(e, DropEvent::Receiving(_))));
        assert!(p.consent(o.id, true).is_none());
        assert!(p
            .reset()
            .iter()
            .any(|e| matches!(e, DropEvent::Finished { success: false, .. })));
    }
}
