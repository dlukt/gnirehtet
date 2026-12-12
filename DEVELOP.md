# Gnirehtet for developers


## Getting started

### Requirements

Use JDK 27, the checked-in Gradle 9.9.4 wrapper and Android Gradle Plugin
9.5.3. Set `JAVA_HOME` and `ANDROID_HOME`, then install the SDK components
with Android command-line tools:

    "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" 'platforms;android-37.2' 'build-tools;37.0.0' platform-tools

Install [rustup](https://rustup.rs/). The repository pins Rust 1.100.1.
Use the committed lockfile when building.

### Build and test

    ./gradlew checkAll debugAll releaseAll
    cd relay-rust
    cargo clippy --locked --all-targets
    cargo audit

Install cargo-audit with `cargo install cargo-audit --version 0.23.0 --locked`.
Actions runs RustSec and OSV-Scanner 2.7.1 on pushes to master, pull requests
and weekly. Run `osv-scanner scan source -r app` to check the JVM
runtime, test and Checkstyle locks. After dependency changes, regenerate them
with `./gradlew :app:check :app:assembleDebug :app:assembleRelease --write-locks` and review the diff.
These locks do not cover the Android Gradle Plugin classpath.

The aggregate Gradle tasks run Android lint, Checkstyle, JVM tests, Rust
formatting and Rust tests. For Android alone, use `:app:check`,
`:app:assembleDebug` or `:app:assembleRelease`. For the relay alone, use
`:relay-rust:check`, `:relay-rust:debug` or `:relay-rust:release`.

The Android client uses minimum API 21, target 29 and version code 11.
Keep the version code in `app/build.gradle`, `REQUIRED_APK_VERSION_CODE`
and `app/tests/check-adb.sh` in sync. The relay checks this value before
installing. The client is sideloaded via adb. Lint warns about the expired
Play publishing target. Testing Play downloads through the VPN does not
establish eligibility to publish this APK on Play.

On Android 12, disable Wi-Fi and mobile data, start the relay and approve the
VPN. Run `app/tests/check-vpn-network.sh` as the adb user. Repeat after USB
reconnection. This check parses Android 12 dumpsys output and verifies the VPN
is registered as its own underlying network. Test actual DNS, HTTP, HTTPS and
a Play download separately.

The Rust loopback tests run with `cargo test --locked`. They bind ephemeral
IPv4 ports and use a local DNS responder. The test build lowers the tunnel
high water mark to exercise backpressure within a single TCP window.

### Release packages

Use Python 3.9+ and a clean checkout. Gradle builds an unsigned release APK.
On the signing workstation, `./release` runs the Android checks and calls
`config/sign-apk` with the permanent PKCS#12 key in
`~/Documents/secrets/gnirehtet/` (0700). Keep `release.p12`, `alias` and
`password` private (0600). Never replace the key. The helper verifies the
APK against the pinned public certificate SHA-256 before packaging.

On Linux, install `gcc-mingw-w64-x86-64` and run `./release` for static
Linux AMD64, Linux ARM64 and Windows AMD64 builds. Select a single target
with `--platform linux-arm64` or see `--help`. Build both macOS targets on
a Mac with Xcode command line tools. Pass `--apk /path/to/gnirehtet.apk`
to reuse the verified APK from the same revision without moving the key.
Each invocation writes versioned ZIPs and a checksum list for that invocation
in `dist/`. Use the same compiler, SDK and linker for byte comparisons.
ZIP entry order, timestamps and modes are fixed. Android dependency metadata
is disabled and the Windows linker omits timestamps. The signature covers
the Android APK. Native executables and ZIPs have no platform signatures
or notarization.

### Release procedure

1. Match the Android version name to the Rust package and lockfile, increment
   the Android version code and update the installation table. Run the tests.
2. On a reviewed branch, dispatch **Build and verify** with **release** enabled.
   This produces candidate artifacts without publishing. Ordinary PR builds
   use a debug APK. The signing step reads repository secrets
   `RELEASE_STORE_BASE64`, `RELEASE_STORE_PASSWORD`, `RELEASE_KEY_ALIAS` and
   `RELEASE_KEY_PASSWORD`. Keep them out of source, arguments and logs.
3. Review all five jobs. Signed builds compare two Android builds, repeat
   signing, rebuild each relay from clean Cargo output, check SHA-256 and
   compare each bundled APK to the same verified APK. Test the ARM64 bundle
   on hardware and record the results on the PR.
4. Only after merge, push the matching stable version tag (for example
   `v3.0.0`) on the reviewed master commit. The workflow checks ancestry and
   version and runs the signed builds. Both Linux ZIPs and Windows must pass
   before publication with `SHA256SUMS.txt`. Each macOS architecture has its
   own build and publication job. After its checks pass and the release exists,
   it adds its ZIP and a matching `.zip.sha256` file. Check with
   `shasum -a 256 -c <archive>.sha256` from the download directory.
5. Check the workflow linked in the release notes for queued, failed or
   cancelled jobs. A missing macOS archive is outstanding. Rerun its failed
   job on the original tag, keeping all verification steps. Only publication
   jobs have release write access.

### Android Studio

To import the project in _Android Studio_: File → Import…

You can edit the Java Android client, execute Gradle tasks and run tests
from Android Studio.


## Overview

The client registers itself as a [VPN], in order to intercept the whole device
network traffic.

It exchanges raw [IPv4 packets] as `byte[]` with the device:
 - it receives packets from the Android applications or system;
 - it must forge response packets.

The client (executed on the Android device) just maintains a TCP connection to
the relay server, and sends the raw packets to it.

This TCP connection is established over _adb_, after we started a reverse
port redirection:

    adb reverse localabstract:gnirehtet tcp:31416

This means that every connection initiated to `localhost:31416` from the device
will be redirected to the port `31416` on the computer, on which the relay
server is listening.

The relay server does all the hard work. It receives the IP packets from every
connected client and opens [standard sockets][berkeley] (which, of course, don't
require _root_) accordingly, then relays data in both directions. This requires
to translate packets between level 3 (on the device side) and level 5 (on the
network side) in the [OSI model].

In a sense, the relay server behaves like a [NAT] (more precisely a
[port-restricted cone NAT][portNAT]), in that it opens connections on behalf of
private peers. However, it differs from a standard NAT in the way it
communicates with the clients (the private peers), by using a very specific
(though simple) protocol, over a TCP connection.

[VPN]: https://developer.android.com/reference/android/net/VpnService.html
[IPv4 packets]: https://en.wikipedia.org/wiki/IPv4#Packet_structure
[OSI model]: https://en.wikipedia.org/wiki/OSI_model
[berkeley]: https://en.wikipedia.org/wiki/Berkeley_sockets
[NAT]: https://en.wikipedia.org/wiki/Network_address_translation
[portNAT]: https://en.wikipedia.org/wiki/Network_address_translation#Methods_of_translation


## Client

The client is an _Android_ project located in [`app/`](app/).

The [`VpnService`] is implemented by [`GnirehtetService`].

We control the application through intents to [`GnirehtetActivity`].

Some configuration options may be passed as extra parameters, converted to a
[`VpnConfiguration`] instance. Currently, the user can configure the DNS servers
to use.

The very first time, Android requests to the user the permission to enable the
VPN. In that case, the API requires to call
[`startActivityForResult`], so we need an [`Activity`]: this is the purpose
of [`GnirehtetActivity`].

[`RelayTunnel`] manages one connection to the relay server.
[`PersistentRelayTunnel`] manages [`RelayTunnel`] instances to handle
reconnections, so that we can stop and start the relay while the client keeps
running.

To send response packets to the system, we must write one packet at a time to
the VPN interface. Since we receive packets from the relay server over a TCP
connection, we have to split writes at packet boundaries: this is the purpose
of [`IPPacketOutputStream`].

[`VpnService`]: https://developer.android.com/reference/android/net/VpnService.html
[`GnirehtetService`]: app/src/main/java/com/github/dlukt/gnirehtet/GnirehtetService.java
[`GnirehtetActivity`]: app/src/main/java/com/github/dlukt/gnirehtet/GnirehtetActivity.java
[`VpnConfiguration`]: app/src/main/java/com/github/dlukt/gnirehtet/VpnConfiguration.java
[`startActivityForResult`]: https://developer.android.com/reference/android/app/Activity.html#startActivityForResult%28android.content.Intent,%20int%29
[`Activity`]: https://developer.android.com/reference/android/app/Activity.html
[`RelayTunnel`]: app/src/main/java/com/github/dlukt/gnirehtet/RelayTunnel.java
[`PersistentRelayTunnel`]: app/src/main/java/com/github/dlukt/gnirehtet/PersistentRelayTunnel.java
[`IPPacketOutputStream`]: app/src/main/java/com/github/dlukt/gnirehtet/IPPacketOutputStream.java


## Relay server

The [Rust relay](relay-rust/) uses [asynchronous I/O] through [Rust mio].
As a consequence, it is essentially monothreaded, so there is no need for
synchronization to handle packets.

[asynchronous I/O]: https://en.wikipedia.org/wiki/Asynchronous_I/O
[Rust mio]: https://docs.rs/mio/1/mio/


### Selector

There are different _socket channels_ registered to a unique _selector_:
 - one for the server socket, listening on port 31416;
 - one for each _client_, accepted by the server socket;
 - one for each _TCP connection_ to the network;
 - one for each _UDP connection_ to the network.

Initially, only the server socket _channel_ is registered.

The [`Selector`][rust/selector] struct wraps the
[`Poll`][mio/Poll] from _mio_ to expose an API accepting event handlers instead
of low-level [tokens][mio/Token]. The _selector_ instance is created in
[`Relay`][rust/relay]. The _channels_ are called _"handles"_ in _mio_; they are
simply the socket instances themselves ([`TcpListener`][mio/TcpListener],
[`TcpStream`][mio/TcpStream] and [`UdpSocket`][mio/UdpSocket]). A
[`Client`][rust/client] is created for every accepted _client_.

Mio readiness is a hint. Drain accepts, reads and writes independently until
`WouldBlock`, EOF, a fatal error or a flow-control limit. The selector keeps a
paused socket's handler and token while removing its OS registration. Resuming
registers it again with the same token. Closing disables the handler immediately
and delays token reuse until dispatch of the current event batch finishes.

[mio/Poll]: https://docs.rs/mio/1/mio/struct.Poll.html
[mio/Token]: https://docs.rs/mio/1/mio/struct.Token.html
[mio/TcpListener]: https://docs.rs/mio/1/mio/net/struct.TcpListener.html
[mio/TcpStream]: https://docs.rs/mio/1/mio/net/struct.TcpStream.html
[mio/UdpSocket]: https://docs.rs/mio/1/mio/net/struct.UdpSocket.html
[rust/selector]: relay-rust/src/relay/selector.rs
[rust/relay]: relay-rust/src/relay/relay.rs
[rust/client]: relay-rust/src/relay/client.rs

![archi](assets/archi.png)

### Client

Each _client_ manages a TCP socket, used to transmit raw IP packets from and to
the _Gnirehtet_ Android client. Thus, these IP packets are encapsulated into TCP
(they are transmitted as the TCP payload).

When a client connects, the relay server assigns an integer id to it, which it
writes to the TCP socket. The client considers itself connected to the relay
server only once it has received this number. This allows to detect any
end-to-end connection issue immediately. For instance, a TCP _connect_ initiated
by a client succeeds whenever a port redirection is enabled (typically through
`adb reverse`), even if the relay server is not listening. In that case, the
first _read_ will fail.


### Packets

[`Ipv4Packet`][rust/ipv4-packet] provides a
structured view to read and write packet data, which is physically stored in the
buffers (the little squares on the schema). Since we handle one packet at a time
with asynchronous I/O, there is no need to copy or synchronize access to the
packets data: the packets just point to the buffer where they are stored.

[rust/ipv4-packet]: relay-rust/src/relay/ipv4\_packet.rs

Each packet contains an instance of _IPv4 headers_ and _transport headers_
(which might be _TCP_ or _UDP_ headers).

Rust restricts shared mutable references.
Therefore, _header data_ classes (`*HeaderData`) are used to store the fields,
and lifetime-bound views (`*Header<'a>` and `*HeaderMut<'a>`) reference both
the raw array and the _header data_:

 - [`ipv4_header`][rust/ipv4-header]:
   - data: `Ipv4HeaderData`
   - view: `Ipv4Header<'a>`
   - mutable view: `Ipv4HeaderMut<'a>`
 - [`tcp_header`][rust/tcp-header]:
   - data: `TcpHeaderData`
   - view: `TcpHeader<'a>`
   - mutable view: `TcpHeaderMut<'a>`
 - [`udp_header`][rust/udp-header]:
   - data: `UdpHeaderData`
   - view: `UdpHeader<'a>`
   - mutable view: `UdpHeaderMut<'a>`

In addition, we use [enums][rust-enums] for _transport headers_ to statically
dispatch calls to _UDP_ and _TCP_ header classes:

 - [`transport_header`][rust/transport-header]:
   - data: `TransportHeaderData`
   - view: `TransportHeader<'a>`
   - mutable view: `TransportHeaderMut<'a>`

[rust/ipv4-header]: relay-rust/src/relay/ipv4\_header.rs
[rust/tcp-header]: relay-rust/src/relay/tcp\_header.rs
[rust/udp-header]: relay-rust/src/relay/udp\_header.rs
[rust/transport-header]: relay-rust/src/relay/transport\_header.rs
[rust-enums]: https://doc.rust-lang.org/book/first-edition/enums.html


### Router

Each _client_ holds a _router_
([`Router`][rust/router]), responsible for sending the
packets to the right _connection_, identified by these 5 properties available in
the IP and transport headers:

 - protocol
 - source address
 - source port
 - destination address
 - destination port

These identifiers are stored in a _connection id_
([`ConnectionId`][rust/connection]),
used as a key to find or create the associated _connection_.

[rust/router]: relay-rust/src/relay/router.rs
[rust/connection]: relay-rust/src/relay/connection.rs


### Connections

A [`Connection`][rust/connection] is either a [`TcpConnection`][rust/tcp-connection]
or a [`UdpConnection`][rust/udp-connection]. Each connection registers its own
channel with the selector.

[rust/connection]: relay-rust/src/relay/connection.rs
[rust/tcp-connection]: relay-rust/src/relay/tcp\_connection.rs
[rust/udp-connection]: relay-rust/src/relay/udp\_connection.rs

The connection is responsible for converting data from level 3 to level 5 for
device-to-network packets, and from level 5 to level 3 for network-to-device
packets. For _UDP connections_, it consists essentially in removing or
adding IP and transport headers. For _TCP connections_, however, it
requires to respond to the client according to the TCP protocol ([RFC 793]),
in such a way as to ensure a correct end-to-end communication.

[RFC 793]: https://tools.ietf.org/html/rfc793

A _packetizer_ ([`Packetizer`][rust/packetizer]) converts from level 5 to level 3 by appending
correct IP and transport headers.

[rust/packetizer]: relay-rust/src/relay/packetizer.rs


#### UDP connection

When the first packet for a specific UDP connection is received from the device,
a new `UdpConnection` is created. It keeps a copy of the IP and UDP headers
of this first packet, swapping the source and the destination, in order to use
them as headers for all response packets.

The relaying is simple for UDP: each packet received from one side must be sent
to the other side, without any splitting or merging (datagram boundaries must be
preserved for UDP).

Since UDP is not a connected protocol, a UDP connection is never "closed".
Therefore, the _selector_ wakes up once per minute (using a timeout) to clean
expired (in practice, unused for more than 2 minutes) UDP connections.


#### TCP connection

`TcpConnection` also keeps, as a reference, a copy of the IP and TCP headers
of the first packet received.

However, contrary to UDP, TCP must provide reliable delivery. In particular,
lost packets have to be retransmitted. Nonetheless, we can take advantage of the
two TCP we are proxifying, so that we can provide reliability by delegating the
retransmission mechanism to them. In fact, it is sufficient to guarantee that
**we cannot lose packets from network to device**.

Indeed, any packet written to a TCP channel is safe, since it will be managed by
the TCP implementation from the system. Losing a raw IP packet received from the
device is also safe: the device TCP implementation will follow the TCP protocol
to retransmit it. Therefore, **dropping packets from device to network does not
break the connection**.

On the other hand, once we retrieved a packet from a TCP channel from the
network, we are responsible for it. Would it be dropped, there would be no way
to recover the connection.

As far as I know, there are only two possible causes of packet loss for which we
are responsible:

 1. When **our buffers are full**, we won't resize them indefinitely, so we have to
drop packets. Typically, this may happen if the data from the network is
received at a higher rate than that they can be sent to the device.

 2. When **a raw packet is considered invalid** by the device, it is rejected.
This may happen for example if the checksum is invalid or if the TCP sequence
number is [out-of-the-window][flow control].

[flow control]: https://en.wikipedia.org/wiki/Transmission_Control_Protocol#Flow_control

Therefore, by [contraposition], if we guarantee that we never retrieve a packet
that we won't be able to store, and that we provide a valid checksum and respect
the client TCP window, then **we won't lose any packet without implementing any
retransmission mechanism**.

[contraposition]: https://en.wikipedia.org/wiki/Contraposition

The Rust relay defers TCP reads at the socket. When the tunnel output queue
reaches 16 maximum IPv4 packets, the relay pauses TCP readers and stops
accepting more input from the tunnel. Control packets from operations already
in progress can still queue in order. Once the queue drains to half that size,
the relay rechecks paused readers against the current TCP window. A weak
reference lets a closed connection disappear while paused.

Only payload bytes queued for the device advance the outgoing TCP data
sequence. In the other direction, the relay acknowledges bytes as the network
socket accepts them. SYN and FIN each consume one sequence number. UDP retains
datagram boundaries across blocked writes and remains best effort under load.


## Hack

For more details, go read the code!

If you find a bug, or have an awesome idea to implement, please discuss and
contribute ;-)
