/*
 * Copyright (C) 2017 Genymobile
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

use log::*;
use mio::net::TcpStream;
use mio::{event::Event, Interest, Token};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::rc::{Rc, Weak};

use super::binary;
use super::close_listener::CloseListener;
use super::ipv4_packet::Ipv4Packet;
use super::ipv4_packet_buffer::Ipv4PacketBuffer;
use super::router::Router;
use super::selector::Selector;
use super::tcp_connection::TcpConnection;

const TAG: &str = "Client";
#[cfg(not(test))]
const HIGH_WATER: usize = 16 * super::ipv4_packet::MAX_PACKET_LENGTH;
// Exercise pause and resume within a single TCP window in loopback tests.
#[cfg(test)]
const HIGH_WATER: usize = 8192;

pub struct Client {
    id: u32,
    channel: ClientChannel,
    client_to_network: Ipv4PacketBuffer,
    router: Router,
    close_listener: Box<dyn CloseListener<Client>>,
    paused: Vec<Weak<RefCell<TcpConnection>>>,
}

/// Borrowed separately while the router dispatches packets.
pub struct ClientChannel {
    stream: TcpStream,
    token: Token,
    output: VecDeque<u8>,
}

impl ClientChannel {
    // Stop taking new payloads at the high water mark. Allow control packets
    // from in-flight operations to queue behind data, preserving wire order.
    pub fn full(&self) -> bool {
        self.output.len() >= HIGH_WATER
    }

    pub fn send_to_client(&mut self, selector: &mut Selector, packet: &Ipv4Packet) {
        debug_assert_eq!(packet.raw().len(), usize::from(packet.length()));
        self.output.extend(packet.raw());
        self.update_interests(selector);
    }

    fn update_interests(&mut self, selector: &mut Selector) {
        let interest = if self.output.is_empty() {
            Interest::READABLE
        } else if self.full() {
            Interest::WRITABLE
        } else {
            Interest::READABLE | Interest::WRITABLE
        };
        selector
            .set_interest(&mut self.stream, self.token, Some(interest))
            .expect("Cannot update tunnel interests");
    }
}

fn flush(stream: &mut impl Write, output: &mut VecDeque<u8>) -> io::Result<()> {
    while !output.is_empty() {
        let bytes = output.as_slices().0;
        match retry_on_intr!(stream.write(bytes)) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                output.drain(..n);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl Client {
    pub fn create(
        id: u32,
        selector: &mut Selector,
        stream: TcpStream,
        close_listener: Box<dyn CloseListener<Client>>,
    ) -> io::Result<Rc<RefCell<Self>>> {
        let rc = Rc::new(RefCell::new(Self {
            id,
            channel: ClientChannel {
                stream,
                token: Token(0),
                // The id shares the normal partial-write path and always precedes packets.
                output: VecDeque::from(binary::to_byte_array(id)),
            },
            client_to_network: Ipv4PacketBuffer::new(),
            router: Router::new(),
            close_listener,
            paused: Vec::new(),
        }));
        let handler = rc.clone();
        {
            let mut client = rc.borrow_mut();
            client.router.set_client(Rc::downgrade(&rc));
            client.channel.token = selector.register(
                &mut client.channel.stream,
                move |selector, event| handler.borrow_mut().on_ready(selector, event),
                Interest::READABLE | Interest::WRITABLE,
            )?;
        }
        Ok(rc)
    }

    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn router(&mut self) -> &mut Router {
        &mut self.router
    }
    pub fn channel(&mut self) -> &mut ClientChannel {
        &mut self.channel
    }

    pub fn pause_reader(&mut self, reader: Weak<RefCell<TcpConnection>>) {
        self.paused.push(reader);
    }

    fn on_ready(&mut self, selector: &mut Selector, event: &Event) {
        if let Err(e) = self.process(selector, event) {
            debug!(target: TAG, "Tunnel closed: {}", e);
            if let Err(e) = selector.deregister(&mut self.channel.stream, self.channel.token) {
                warn!(target: TAG, "Cannot deregister client: {}", e);
            }
            self.router.clear(selector);
            self.close_listener.on_closed(self);
        }
    }

    fn process(&mut self, selector: &mut Selector, event: &Event) -> io::Result<()> {
        if event.is_writable() || event.is_write_closed() || event.is_error() {
            flush(&mut self.channel.stream, &mut self.channel.output)?;
            if self.channel.output.len() <= HIGH_WATER / 2 {
                for reader in self.paused.drain(..).filter_map(|weak| weak.upgrade()) {
                    reader.borrow_mut().resume_read(selector);
                }
            }
        }
        if event.is_readable() || event.is_read_closed() || event.is_error() {
            while !self.channel.full() {
                match retry_on_intr!(self.client_to_network.read_from(&mut self.channel.stream)) {
                    Ok(true) => {
                        while let Some(packet) = self.client_to_network.as_ipv4_packet() {
                            self.router
                                .send_to_network(selector, &mut self.channel, &packet);
                            self.client_to_network.next();
                        }
                    }
                    Ok(false) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
        }
        self.channel.update_interests(selector);
        Ok(())
    }

    pub fn clean_expired_connections(&mut self, selector: &mut Selector) {
        self.router.clean_expired_connections(selector);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_write_then_would_block_preserves_id_and_packet_order() {
        struct ShortWriter(Vec<u8>);
        impl Write for ShortWriter {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                if !self.0.is_empty() {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                self.0.extend_from_slice(&data[..2]);
                Ok(2)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut output = VecDeque::from(binary::to_byte_array(0x01020304));
        output.extend(b"packet");
        let mut writer = ShortWriter(Vec::new());
        flush(&mut writer, &mut output).unwrap();
        assert_eq!(writer.0, [1, 2]);
        flush(&mut writer.0, &mut output).unwrap();
        assert_eq!(writer.0, b"\x01\x02\x03\x04packet");
        assert!(output.is_empty());
    }
}
