// QA-only, authenticated localhost UDP data plane for continuous native motion.
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::net::SocketAddr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovementPacket {
    pub epoch: u64,
    pub sequence: u64,
    reliable_id: Option<u64>,
    restore_fence: Option<(u64, u64)>,
    drag_generation: Option<u64>,
    pub json: String,
}

fn bounded_number(value: &serde_json::Value, key: &str) -> Option<u64> {
    let n = value.get(key)?.as_u64()?;
    if n <= (1_u64 << 53) - 1 { Some(n) } else { None }
}

pub fn authenticate_move(raw: &[u8], expected_token: &str) -> Option<MovementPacket> {
    authenticate_control(raw, expected_token, false)
}

fn authenticate_control(raw: &[u8], expected_token: &str, allow_restore: bool) -> Option<MovementPacket> {
    if raw.is_empty() || raw.len() > 4096 || expected_token.len() < 32 {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_slice(raw).ok()?;
    let status = parsed.get("status")?.as_str()?;
    if (status != "move-request" && !(allow_restore && status == "restore-request")) ||
       parsed.get("token")?.as_str()? != expected_token ||
       parsed.get("companion_id")?.as_str()? != "default" {
        return None;
    }
    let epoch = bounded_number(&parsed, "move_epoch")?;
    let sequence = bounded_number(&parsed, "sequence")?;
    if epoch == 0 || sequence == 0 { return None; }
    let reliable_id = if parsed.get("reliable_id").is_some() {
        let id = bounded_number(&parsed, "reliable_id")?;
        if !allow_restore || id == 0 { return None; }
        Some(id)
    } else { None };
    let restore_fence = if status == "restore-request" {
        reliable_id?;
        let canonical = bounded_number(&parsed, "canonical_sequence")?;
        if canonical == 0 || parsed.get("visibility_desired")?.as_bool()? != true { return None; }
        Some((epoch, canonical))
    } else { None };
    let feet = parsed.get("desktop_feet")?.as_array()?;
    let anchor = parsed.get("normalized_anchor")?.as_array()?;
    if feet.len() != 2 || anchor.len() != 2 { return None; }
    for point in feet {
        let n = point.as_f64()?;
        if !n.is_finite() || n.abs() > 1_000_000.0 { return None; }
    }
    for value in anchor {
        let n = value.as_f64()?;
        if !n.is_finite() || !(0.0..=1.0).contains(&n) { return None; }
    }
    for key in ["movement_state", "attachment_state", "surface_kind"] {
        if parsed.get(key)?.as_str()?.len() > 128 { return None; }
    }
    if !parsed.get("visibility_generation")?.is_u64() ||
       !parsed.get("visibility_desired")?.is_boolean() {
        return None;
    }
    let drag_generation = bounded_number(&parsed, "drag_generation");
    Some(MovementPacket { epoch, sequence, reliable_id, restore_fence, drag_generation, json: parsed.to_string() })
}

// Native HWND movement must respect ownership independently of solver sequence.
pub fn allows_native_placement(packet: &MovementPacket, generation: u64, dragging: bool) -> bool {
    !dragging && packet.drag_generation == Some(generation)
}

pub fn superseded_by_native_drag(packet: &MovementPacket, generation: u64, dragging: bool) -> bool {
    packet.drag_generation.map_or(false, |g| g < generation || (g == generation && dragging))
}

pub fn bind_loopback_port(port: u16) -> Result<UdpSocket, String> {
    if !(1024..=65535).contains(&port) {
        return Err(format!("invalid QA movement port {port}"));
    }
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port))
        .map_err(|err| format!("QA movement loopback bind failed: {err}"))?;
    socket.set_nonblocking(true)
        .map_err(|err| format!("QA movement loopback nonblocking failed: {err}"))?;
    Ok(socket)
}

// Production native launcher requests an OS-owned ephemeral port. Keep
// this separate from explicit-port legacy QA, which must still reject zero.
pub fn bind_allocated_loopback_port() -> Result<UdpSocket, String> {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|err| format!("Movement loopback allocation failed: {err}"))?;
    if socket.local_addr().map_err(|err| err.to_string())?.port() < 1024 {
        return Err("Invalid allocated movement port".into());
    }
    socket.set_nonblocking(true)
        .map_err(|err| format!("Movement loopback nonblocking failed: {err}"))?;
    Ok(socket)
}

pub fn poll_latest(socket: &UdpSocket, expected_token: &str) -> Option<MovementPacket> {
    let mut buffer = [0_u8; 4097];
    let mut latest: Option<MovementPacket> = None;
    // Bound work per GUI pump so a local process cannot starve Win32 input.
    for _ in 0..96 {
        match socket.recv_from(&mut buffer) {
            Ok((len, address)) => {
                if address.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) { continue; }
                if let Some(candidate) = authenticate_move(&buffer[..len], expected_token) {
                    if latest.as_ref().map_or(true, |current|
                        (candidate.epoch, candidate.sequence) > (current.epoch, current.sequence)
                    ) {
                        latest = Some(candidate);
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(_) => break,
        }
    }
    latest
}

// Experimental v1 stop-and-wait lane. Reliable controls are never folded into
// the latest-motion buffer. One authenticated endpoint owns the receipt stream.
#[derive(Default)]
pub struct ReliableReceiver {
    last: Option<(u64, SocketAddr, String)>,
    stream_floor: (u64, u64),
}

impl ReliableReceiver {
    #[cfg(test)]
    fn accept<F>(&mut self, raw: &[u8], address: SocketAddr, token: &str, apply: F) -> Option<String>
    where F: FnMut(&MovementPacket) -> bool {
        let packet = authenticate_control(raw, token, true)?;
        self.accept_packet(packet, address, token, apply)
    }

    fn accept_packet<F>(&mut self, packet: MovementPacket, address: SocketAddr, token: &str, mut apply: F) -> Option<String>
    where F: FnMut(&MovementPacket) -> bool {
        if address.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) { return None; }
        let id = packet.reliable_id?;
        if let Some((last_id, peer, document)) = &self.last {
            if address != *peer { return None; }
            if id == *last_id {
                // Lost ACK: identical retransmission is acknowledged without
                // executing SetWindowPos or restore a second time.
                if packet.json != *document { return None; }
            } else {
                if id != last_id + 1 || !apply(&packet) { return None; }
                self.last = Some((id, address, packet.json));
            }
        } else {
            if id != 1 || !apply(&packet) { return None; }
            self.last = Some((id, address, packet.json));
        }
        if let Some(fence) = packet.restore_fence {
            self.stream_floor = self.stream_floor.max(fence);
        }
        Some(serde_json::json!({"status":"move-control-ack","token":token,
            "companion_id":"default","reliable_id":id,
            "move_epoch":packet.epoch,"sequence":packet.sequence}).to_string())
    }

    pub fn poll<F>(&mut self, socket: &UdpSocket, token: &str, mut apply: F)
    where F: FnMut(&MovementPacket) -> bool {
        let mut buffer = [0_u8; 4097];
        let mut latest: Option<MovementPacket> = None;
        for _ in 0..96 {
            match socket.recv_from(&mut buffer) {
                Ok((len, address)) => {
                    if address.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) { continue; }
                    let raw = &buffer[..len];
                    let Some(packet) = authenticate_control(raw, token, true) else { continue; };
                    if self.last.as_ref().map_or(false, |(_, peer, _)| *peer != address) { continue; }
                    if packet.reliable_id.is_some() {
                        // Finish pre-control stream first; native sequence and
                        // visibility fences still guard delayed old datagrams.
                        if let Some(previous) = latest.take() { apply(&previous); }
                        if let Some(ack) = self.accept_packet(packet, address, token, &mut apply) {
                            let _ = socket.send_to(ack.as_bytes(), address);
                        }
                    } else if (packet.epoch, packet.sequence) > self.stream_floor
                        && latest.as_ref().map_or(true, |current|
                            (packet.epoch, packet.sequence) > (current.epoch, current.sequence)) {
                        latest = Some(packet);
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        if let Some(packet) = latest { apply(&packet); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocated_receiver_keeps_loopback_port_and_explicit_zero_is_rejected() {
        assert!(bind_loopback_port(0).is_err());
        let socket = bind_allocated_loopback_port().unwrap();
        let addr = socket.local_addr().unwrap();
        assert_eq!(addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert!(addr.port() >= 1024);
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        assert_ne!(peer.local_addr().unwrap().port(), addr.port());
    }
    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    fn packet(epoch: u64, seq: u64, token: &str) -> String {
        format!(r#"{{"status":"move-request","token":"{token}","companion_id":"default",
         "sequence":{seq},"move_epoch":{epoch},"desktop_feet":[100.5,200.5],
         "normalized_anchor":[0.5,0.9],"movement_state":"walking",
         "attachment_state":"ground","surface_kind":"floor",
         "visibility_generation":1,"visibility_desired":true}}"#)
    }

    fn control(id: u64, epoch: u64, seq: u64, status: &str, token: &str) -> String {
        let mut value: serde_json::Value = serde_json::from_str(&packet(epoch,seq,token)).unwrap();
        value["reliable_id"] = serde_json::json!(id);
        value["status"] = serde_json::json!(status);
        if status == "restore-request" { value["canonical_sequence"] = serde_json::json!(seq - 1); }
        value.to_string()
    }

    #[test]
    fn reliable_duplicate_gap_auth_and_rejection() {
        let mut receiver = ReliableReceiver::default();
        let peer: SocketAddr = "127.0.0.1:50001".parse().unwrap();
        let other: SocketAddr = "127.0.0.1:50002".parse().unwrap();
        let mut applied = 0;
        let mut apply = |_: &MovementPacket| { applied += 1; true };
        let first = control(1,1,10,"move-request",TOKEN);
        let third = control(3,1,12,"move-request",TOKEN);
        assert!(authenticate_move(first.as_bytes(),TOKEN).is_none());
        assert!(receiver.accept(third.as_bytes(),peer,TOKEN,&mut apply).is_none());
        assert!(receiver.accept(control(1,1,10,"move-request","bad").as_bytes(),peer,TOKEN,&mut apply).is_none());
        assert!(receiver.accept(first.as_bytes(),peer,TOKEN, |_| false).is_none());
        let ack = receiver.accept(first.as_bytes(),peer,TOKEN,&mut apply).unwrap();
        let decoded: serde_json::Value = serde_json::from_str(&ack).unwrap();
        assert_eq!(decoded["reliable_id"],1);
        assert_eq!(decoded["sequence"],10);
        assert_eq!(receiver.accept(first.as_bytes(),peer,TOKEN,&mut apply),Some(ack));
        assert!(receiver.accept(first.as_bytes(),other,TOKEN,&mut apply).is_none());
        assert!(receiver.accept(control(1,1,11,"move-request",TOKEN).as_bytes(),peer,TOKEN,&mut apply).is_none());
        assert!(receiver.accept(third.as_bytes(),peer,TOKEN,&mut apply).is_none());
        let second = control(2,1,13,"restore-request",TOKEN);
        assert!(receiver.accept(second.as_bytes(),peer,TOKEN,&mut apply).is_some());
        assert!(receiver.accept(first.as_bytes(),peer,TOKEN,&mut apply).is_none());
        assert_eq!(applied,2);
    }

    #[test]
    fn reliable_socket_ack_preserves_control_order_and_latest_motion() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        server.set_nonblocking(true).unwrap();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
        let address = server.local_addr().unwrap();
        let mut receiver = ReliableReceiver::default();
        for json in [packet(1,1,TOKEN),packet(1,2,TOKEN),control(1,1,3,"move-request",TOKEN),control(1,1,3,"move-request",TOKEN),packet(1,4,TOKEN),packet(1,5,TOKEN)] {
            client.send_to(json.as_bytes(),address).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut applied = Vec::new();
        receiver.poll(&server,TOKEN,|p| {applied.push(p.sequence);true});
        assert_eq!(applied,vec![2,3,5]);
        let mut buf=[0;4096];
        for _ in 0..2 {
            let (len,from)=client.recv_from(&mut buf).unwrap();
            assert_eq!(from,address);
            let ack: serde_json::Value=serde_json::from_slice(&buf[..len]).unwrap();
            assert_eq!(ack["reliable_id"],1);
            assert_eq!(ack["sequence"],3);
        }
    }

    #[test]
    fn drag_generation_fences_pre_drag_and_active_drag_packets() {
        let mut v: serde_json::Value = serde_json::from_str(&control(1,1,500,"move-request",TOKEN)).unwrap();
        v["drag_generation"] = serde_json::json!(0);
        let old = authenticate_control(v.to_string().as_bytes(),TOKEN,true).unwrap();
        assert!(allows_native_placement(&old,0,false));
        assert!(!allows_native_placement(&old,1,true));
        assert!(!allows_native_placement(&old,2,false));
        v["drag_generation"] = serde_json::json!(1);
        let during = authenticate_control(v.to_string().as_bytes(),TOKEN,true).unwrap();
        assert!(!allows_native_placement(&during,1,true));
        assert!(!allows_native_placement(&during,2,false));
        v["drag_generation"] = serde_json::json!(2);
        let commit = authenticate_control(v.to_string().as_bytes(),TOKEN,true).unwrap();
        assert!(allows_native_placement(&commit,2,false));
        assert!(!allows_native_placement(&commit,3,true));
        v.as_object_mut().unwrap().remove("drag_generation");
        assert!(!allows_native_placement(&authenticate_control(v.to_string().as_bytes(),TOKEN,true).unwrap(),0,false));
    }

    #[test]
    fn restore_fences_late_stream_packets() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        server.set_nonblocking(true).unwrap();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        let addr = server.local_addr().unwrap();
        let mut receiver = ReliableReceiver::default();
        for json in [control(1,1,100,"restore-request",TOKEN),packet(1,90,TOKEN),packet(1,99,TOKEN)] {
            client.send_to(json.as_bytes(),addr).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut applied = Vec::new();
        receiver.poll(&server,TOKEN,|p| { applied.push(p.sequence); true });
        assert_eq!(applied,vec![100]);
        client.send_to(packet(1,101,TOKEN).as_bytes(),addr).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        receiver.poll(&server,TOKEN,|p| { applied.push(p.sequence); true });
        assert_eq!(applied,vec![100,101]);
    }

    #[test]
    fn reliable_godot_cross_runtime_qa() {
        let Ok(godot) = std::env::var("OCP_QA_GODOT_EXE") else { return; };
        let Ok(project) = std::env::var("OCP_QA_GODOT_PROJECT") else { return; };
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        server.set_nonblocking(true).unwrap();
        let log = std::env::temp_dir().join(format!("ocp-reliable-cross-{}-{}.log",std::process::id(),server.local_addr().unwrap().port()));
        let mut child = std::process::Command::new(godot)
            .args(["--headless","--path",&project,"--script",
                "res://scripts/runtime_v3/tests/native_move_reliable_rust_sender.gd",
                "--log-file",log.to_str().unwrap()])
            .env("OCP_QA_UDP_TEST_PORT",server.local_addr().unwrap().port().to_string())
            .env("OCP_QA_UDP_TEST_TOKEN",TOKEN)
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
            .spawn().expect("start Godot reliable sender");
        let mut receiver=ReliableReceiver::default();
        let mut applied=Vec::new();
        let mut restores=0;
        let mut rejected_once=false;
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(30);
        loop {
            receiver.poll(&server,TOKEN,|packet| {
                if packet.sequence==1 && !rejected_once {
                    rejected_once=true;
                    return false; // no ACK; Godot must retry this exact control.
                }
                if packet.restore_fence.is_some() { restores+=1; }
                applied.push(packet.sequence);
                true
            });
            if child.try_wait().unwrap().is_some() { break; }
            if std::time::Instant::now()>=deadline {
                child.kill().ok(); child.wait().ok();
                panic!("Godot reliable sender timeout applied={} rejected_once={} log={}",applied.len(),rejected_once,
                    std::fs::read_to_string(&log).unwrap_or_default());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let status=child.wait().unwrap();
        let stdout=std::fs::read_to_string(&log).unwrap_or_default();
        println!("{stdout}");
        assert!(status.success() && !stdout.contains("SCRIPT ERROR:"),"{stdout}");
        assert!(stdout.contains("OCP_RELIABLE_CROSS_RUNTIME="));
        std::fs::remove_file(&log).ok();
        assert_eq!(applied,(1_u64..=120).collect::<Vec<_>>());
        assert_eq!(restores,12);
        assert!(rejected_once);
    }

    #[test]
    fn rejects_bad_tokens_malformed_packets_and_infinite_or_invalid_coordinates() {
        assert!(authenticate_move(packet(1,1,TOKEN).as_bytes(),TOKEN).is_some());
        assert!(authenticate_move(packet(1,1,"bad").as_bytes(),TOKEN).is_none());
        assert!(authenticate_move(b"{invalid",TOKEN).is_none());
        assert!(authenticate_move(packet(0,1,TOKEN).as_bytes(),TOKEN).is_none());
        assert!(authenticate_move(packet(1,0,TOKEN).as_bytes(),TOKEN).is_none());
        assert!(authenticate_move(packet(1,1,TOKEN).replace("0.9","1.9").as_bytes(),TOKEN).is_none());
        assert!(authenticate_move(packet(1,1,TOKEN).replace("100.5","1000001").as_bytes(),TOKEN).is_none());
        assert!(authenticate_move(&vec![0_u8; 5000],TOKEN).is_none());
    }

    #[test]
    fn real_godot_to_rust_loopback_qa() {
        // Optional in generic CI, mandatory in physical-host acceptance:
        // set both environment variables to run this cross-runtime test.
        let Ok(godot) = std::env::var("OCP_QA_GODOT_EXE") else { return; };
        let Ok(project) = std::env::var("OCP_QA_GODOT_PROJECT") else { return; };
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket.set_nonblocking(true).unwrap();
        let port = socket.local_addr().unwrap().port();
        let mut child = std::process::Command::new(godot)
            .args(["--headless", "--path", &project, "--script",
                "res://scripts/runtime_v3/tests/native_move_udp_sender_smoke.gd"])
            .env("OCP_QA_UDP_TEST_PORT", port.to_string())
            .env("OCP_QA_UDP_TEST_TOKEN", TOKEN)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("launch Godot test sender");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(9);
        let exit_status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                child.kill().ok();
                child.wait().ok();
                panic!("Godot QA sender exceeded 9-second bounded deadline");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(exit_status.success(), "Godot loopback test sender failed");
        let received = poll_latest(&socket, TOKEN).expect("Rust received no authenticated Godot movement");
        assert_eq!((received.epoch, received.sequence), (2, 1));
        assert!(received.json.contains("\"desktop_feet\":[270.0,752.0]"));
    }

    #[test]
    fn rejects_external_and_privileged_ports() {
        assert!(bind_loopback_port(80).is_err());
    }

    #[test]
    fn latest_authenticated_packet_wins_and_epoch_resets_sequence() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        server.set_nonblocking(true).unwrap();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let target = SocketAddr::from((Ipv4Addr::LOCALHOST, server.local_addr().unwrap().port()));
        for payload in [
            packet(1, 103, TOKEN), packet(1, 101, TOKEN), packet(1, 999, "wrong"),
            packet(2, 1, TOKEN), packet(1, 1999, TOKEN),
        ] {
            client.send_to(payload.as_bytes(), target).unwrap();
        }
        let latest = poll_latest(&server, TOKEN).unwrap();
        assert_eq!((latest.epoch, latest.sequence), (2, 1));
        assert!(poll_latest(&server, TOKEN).is_none());
    }
}
