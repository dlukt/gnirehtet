// Exercise the real selector and IPv4 tunnel protocol against local sockets.
// Only the test peer runs separately. The relay still uses one poll loop.
use super::{Selector, TunnelServer};
use mio::Events;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(5);

fn with_relay(test: impl FnOnce(SocketAddr)) {
    let (addr_tx, addr_rx) = mpsc::channel();
    let (stop, done) = mpsc::channel::<()>();
    let relay = thread::spawn(move || {
        let mut selector = Selector::create().unwrap();
        let server = TunnelServer::create(0, &mut selector).unwrap();
        addr_tx
            .send(server.borrow().tcp_listener.local_addr().unwrap())
            .unwrap();
        let mut events = Events::with_capacity(64);
        while done.try_recv() == Err(mpsc::TryRecvError::Empty) {
            selector
                .poll(&mut events, Some(Duration::from_millis(20)))
                .unwrap();
            selector.run_handlers(&events);
        }
    });
    test(addr_rx.recv_timeout(TIMEOUT).unwrap());
    drop(stop);
    relay.join().unwrap();
}

fn connect(addr: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    stream.set_nodelay(true).unwrap();
    stream
}

fn read_u32(stream: &mut TcpStream) -> u32 {
    let mut bytes = [0; 4];
    stream.read_exact(&mut bytes).unwrap();
    u32::from_be_bytes(bytes)
}

fn receive(stream: &mut TcpStream) -> Vec<u8> {
    let mut packet = vec![0; 20];
    stream.read_exact(&mut packet).unwrap();
    assert_eq!(&packet[12..20], &[10, 0, 2, 2, 10, 0, 0, 2]);
    packet.resize(u16::from_be_bytes([packet[2], packet[3]]) as usize, 0);
    stream.read_exact(&mut packet[20..]).unwrap();
    packet
}

fn frame(port: u16, proto: u8, size: usize) -> Vec<u8> {
    let mut p = vec![0; size];
    p[0] = 0x45;
    p[2..4].copy_from_slice(&(size as u16).to_be_bytes());
    p[8] = 64;
    p[9] = proto;
    p[12..20].copy_from_slice(&[10, 0, 0, 2, 10, 0, 2, 2]);
    p[20..22].copy_from_slice(&40000u16.to_be_bytes());
    p[22..24].copy_from_slice(&port.to_be_bytes());
    p
}

#[test]
fn burst_accept_dns_datagrams_and_reconnect() {
    with_relay(|addr| {
        let mut tunnels: Vec<_> = (0..8).map(|_| connect(addr)).collect();
        for (i, tunnel) in tunnels.iter_mut().enumerate() {
            assert_eq!(read_u32(tunnel), i as u32);
        }
        let dns = UdpSocket::bind("127.0.0.1:0").unwrap();
        dns.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut query = *b"\x00\x00\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03org\x00\x00\x01\x00\x01";
        let mut burst = Vec::new();
        for id in 0..16 {
            query[1] = id;
            let mut p = frame(dns.local_addr().unwrap().port(), 17, 28 + query.len());
            p[24..26].copy_from_slice(&((8 + query.len()) as u16).to_be_bytes());
            p[28..].copy_from_slice(&query);
            burst.extend(p);
        }
        let tunnel = &mut tunnels[0];
        tunnel.write_all(&burst[..7]).unwrap();
        tunnel.write_all(&burst[7..]).unwrap();
        for id in 0..16 {
            let mut buf = [0; 512];
            let (n, peer) = dns.recv_from(&mut buf).unwrap();
            query[1] = id;
            assert_eq!(&buf[..n], query);
            buf[2..4].copy_from_slice(&[0x81, 0x80]);
            buf[7] = 1;
            buf[n..n + 16].copy_from_slice(&[192, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1]);
            dns.send_to(&buf[..n + 16], peer).unwrap();
        }
        for id in 0..16 {
            let reply = receive(tunnel);
            assert_eq!(reply[9], 17);
            assert_eq!(&reply[28..32], &[0, id, 0x81, 0x80]);
            assert_eq!(&reply[reply.len() - 4..], &[192, 0, 2, 1]);
        }
        drop(tunnels);
        assert_eq!(read_u32(&mut connect(addr)), 8);
    });
}

fn segment(port: u16, seq: u32, ack: u32, flags: u8, window: u16, data: &[u8]) -> Vec<u8> {
    let mut p = frame(port, 6, 40 + data.len());
    p[24..28].copy_from_slice(&seq.to_be_bytes());
    p[28..32].copy_from_slice(&ack.to_be_bytes());
    p[32] = 0x50;
    p[33] = flags;
    p[34..36].copy_from_slice(&window.to_be_bytes());
    p[40..].copy_from_slice(data);
    p
}

fn number(p: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(p[offset..offset + 4].try_into().unwrap())
}

#[test]
fn tcp_window_backpressure_sequence_wrap_and_half_close() {
    with_relay(|addr| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut tunnel = connect(addr);
        read_u32(&mut tunnel);
        let mut seq = u32::MAX - 100;
        tunnel
            .write_all(&segment(port, seq, 0, 2, 65535, &[]))
            .unwrap();
        let syn = receive(&mut tunnel);
        seq = seq.wrapping_add(1);
        assert_eq!(syn[33], 0x12);
        assert_eq!(number(&syn, 28), seq);
        let mut ack = number(&syn, 24).wrapping_add(1);
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(TIMEOUT)).unwrap();
        peer.set_write_timeout(Some(TIMEOUT)).unwrap();
        let data: Vec<_> = (0..2 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        // Data on the handshake ACK, a closed receive window and FIN on the final upload.
        for (i, chunk) in data.chunks(8192).enumerate() {
            let last = (i + 1) * 8192 == data.len();
            tunnel
                .write_all(&segment(port, seq, ack, 0x10 | u8::from(last), 0, chunk))
                .unwrap();
            seq = seq.wrapping_add(chunk.len() as u32 + u32::from(last));
            loop {
                let response = receive(&mut tunnel);
                assert_eq!(response[33], 0x10);
                assert_eq!(number(&response, 24), ack);
                if number(&response, 28) == seq {
                    break;
                }
            }
            let mut upload = vec![0; chunk.len()];
            peer.read_exact(&mut upload).unwrap();
            assert_eq!(upload, chunk);
        }
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        let writer = thread::spawn(move || peer.write_all(&data).unwrap());
        tunnel
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let e = tunnel.peek(&mut [0]).unwrap_err();
        assert!(matches!(
            e.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ));
        tunnel.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut count = 0;
        loop {
            tunnel
                .write_all(&segment(port, seq, ack, 0x10, 65535, &[]))
                .unwrap();
            let response = receive(&mut tunnel);
            assert_eq!(number(&response, 24), ack);
            assert_eq!(number(&response, 28), seq);
            if response[33] == 0x11 {
                break;
            }
            assert_eq!(response[33], 0x18);
            for &byte in &response[40..] {
                assert_eq!(byte, (count % 251) as u8);
                count += 1;
            }
            ack = ack.wrapping_add((response.len() - 40) as u32);
        }
        assert_eq!(count, 2 * 1024 * 1024);
        tunnel
            .write_all(&segment(port, seq, ack.wrapping_add(1), 0x10, 65535, &[]))
            .unwrap();
        writer.join().unwrap();
    });
}

#[test]
fn refused_connect_resets_then_same_tuple_can_reconnect() {
    with_relay(|addr| {
        let unused = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = unused.local_addr().unwrap();
        drop(unused);
        let mut tunnel = connect(addr);
        read_u32(&mut tunnel);
        let syn = segment(endpoint.port(), 10, 0, 2, 65535, &[]);
        tunnel.write_all(&syn).unwrap();
        let rst = receive(&mut tunnel);
        assert_eq!(rst[33], 0x14);
        assert_eq!(number(&rst, 28), 11);
        let _listener = TcpListener::bind(endpoint).unwrap();
        tunnel.write_all(&syn).unwrap();
        assert_eq!(receive(&mut tunnel)[33], 0x12);
        // Tear down the tunnel while its TCP route is paused waiting for ACK.
        drop(tunnel);
        let mut next = connect(addr);
        assert_eq!(read_u32(&mut next), 1);
        next.write_all(&syn).unwrap();
        assert_eq!(receive(&mut next)[33], 0x12);
    });
}
