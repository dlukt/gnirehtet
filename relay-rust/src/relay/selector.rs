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

use mio::event::{Event, Source};
use mio::{Events, Interest, Poll, Token};
use slab::Slab;
use std::io;
use std::rc::Rc;
use std::time::Duration;

type Handler = Rc<dyn Fn(&mut Selector, &Event)>;

struct Entry {
    handler: Option<Handler>,
    interest: Option<Interest>,
}

pub struct Selector {
    poll: Poll,
    handlers: Slab<Entry>,
    retired: Vec<Token>,
}

impl Selector {
    pub fn create() -> io::Result<Self> {
        Ok(Self {
            poll: Poll::new()?,
            handlers: Slab::with_capacity(1024),
            retired: Vec::new(),
        })
    }

    pub fn register(
        &mut self,
        source: &mut impl Source,
        handler: impl Fn(&mut Selector, &Event) + 'static,
        interest: Interest,
    ) -> io::Result<Token> {
        let slot = self.handlers.vacant_entry();
        let token = Token(slot.key());
        self.poll.registry().register(source, token, interest)?;
        slot.insert(Entry {
            handler: Some(Rc::new(handler)),
            interest: Some(interest),
        });
        Ok(token)
    }

    // A paused socket keeps its handler and token, but has no OS registration.
    pub fn set_interest(
        &mut self,
        source: &mut impl Source,
        token: Token,
        next: Option<Interest>,
    ) -> io::Result<()> {
        let entry = &mut self.handlers[token.0];
        let registry = self.poll.registry();
        match (entry.interest, next) {
            (old, new) if old == new => return Ok(()),
            (None, Some(i)) => registry.register(source, token, i)?,
            (Some(_), Some(i)) => registry.reregister(source, token, i)?,
            (Some(_), None) => registry.deregister(source)?,
            (None, None) => return Ok(()),
        }
        entry.interest = next;
        Ok(())
    }

    pub fn deregister(&mut self, source: &mut impl Source, token: Token) -> io::Result<()> {
        let entry = &mut self.handlers[token.0];
        // Ignore remaining events immediately, but don't recycle this token within the batch.
        if entry.handler.take().is_some() {
            self.retired.push(token);
            if entry.interest.take().is_some() {
                self.poll.registry().deregister(source)?;
            }
        }
        Ok(())
    }

    pub fn poll(&mut self, events: &mut Events, timeout: Option<Duration>) -> io::Result<()> {
        self.poll.poll(events, timeout)
    }

    pub fn run_handlers(&mut self, events: &Events) {
        for event in events {
            if let Some(handler) = self
                .handlers
                .get(event.token().0)
                .filter(|entry| entry.interest.is_some())
                .and_then(|entry| entry.handler.clone())
            {
                handler(self, event);
            }
        }
        for token in self.retired.drain(..) {
            self.handlers.remove(token.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio::net::UdpSocket;
    use std::cell::Cell;

    #[test]
    fn pause_resume_and_retire_with_events_in_flight() {
        let mut selector = Selector::create().unwrap();
        let mut socket = UdpSocket::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        let token = selector
            .register(
                &mut socket,
                move |_, _| seen.set(seen.get() + 1),
                Interest::READABLE,
            )
            .unwrap();
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sender
            .send_to(b"pending", socket.local_addr().unwrap())
            .unwrap();
        let mut events = Events::with_capacity(8);
        let timeout = Some(Duration::from_secs(2));
        selector.poll(&mut events, timeout).unwrap();
        assert!(!events.is_empty());
        selector.set_interest(&mut socket, token, None).unwrap();
        selector.run_handlers(&events);
        assert_eq!(calls.get(), 0);
        selector
            .set_interest(&mut socket, token, Some(Interest::READABLE))
            .unwrap();
        selector.poll(&mut events, timeout).unwrap();
        selector.run_handlers(&events);
        assert_eq!(calls.get(), 1);
        selector.set_interest(&mut socket, token, None).unwrap();
        selector.deregister(&mut socket, token).unwrap();
        let next = selector
            .register(
                &mut socket,
                |_, _| panic!("stale event"),
                Interest::READABLE,
            )
            .unwrap();
        assert_ne!(token, next);
        selector.run_handlers(&events);
        assert_eq!(calls.get(), 1);
        assert!(!selector.handlers.contains(token.0));
    }
}
