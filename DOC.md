# General Software Architecture

## Events

Each instance of allonzy can emit and receive events, where
an event is either a mouse or keyboard event for now.

The general Architecture is shown in the following flow chart:
```mermaid
graph TD
    A[Wayland Backend] -->|WaylandEvent| D{Input}
    B[X11 Backend] -->|X11Event| D{Input}
    C[Windows Backend] -->|WindowsEvent| D{Input}
    D -->|Abstract Event| E[Emitter]
    E -->|Encrypted Event| F[Receiver]
    F -->|Abstract Event| G{Dispatcher}
    G -->|Wayland Event| H[Wayland Backend]
    G -->|X11 Event| I[X11 Backend]
    G -->|Windows Event| J[Windows Backend]
```

### Input
The input component is responsible for translating inputs from a given backend
to a standardized format and passing them to the event emitter.

### Emitter
The event emitter serializes events and sends them over the network
to the correct client.

### Receiver
The receiver receives events over the network and deserializes them into
the standardized event format.

### Dispatcher
The dispatcher component takes events from the event receiver and passes them
to the correct backend corresponding to the type of client.


## Transport

The connecting device tries QUIC (port + 1), then DTLS over UDP, then TLS over
TCP, and stays with whichever connects first. All of them use the same
certificate; the listening device only accepts authorized fingerprints.

DTLS sends one event per datagram. QUIC and TCP use a single reliable stream:
- The connecting device sends the stream version (one byte). The listening
  device echoes it once it has authorized the connecting one.
- Afterwards, each event is prefixed with its length (one byte).

The clipboard is sent over QUIC only, as a separate low priority stream per
transfer: one byte for the type (0: UTF-8 text, 1: PNG), then the content.

## Problems
The general Idea is to have a bidirectional connection by default, meaning
any connected device can not only receive events but also send events back.

This way when connecting e.g. a PC to a Laptop, either device can be used
to control the other.

It needs to be ensured, that whenever a device is controlled the controlled
device does not transmit the events back to the original sender.
Otherwise events are multiplied and either one of the instances crashes.

To keep the implementation of input backends simple this needs to be handled
on the server level.

## Device State - Active and Inactive
To solve this problem, each device can be in exactly two states:

Either events are sent or received.

This ensures that
- a) Events can never result in a feedback loop.
- b) As soon as a virtual input enters another client, allonzy will stop receiving events,
which ensures clients can only be controlled directly and not indirectly through other clients.

