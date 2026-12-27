# connectrpc-h2: design and method

An experimental HTTP/2 protocol core for connectrpc, written from RFC 9113
rather than derived from an existing implementation. It answers one question
from [#376]: can a stack with a single owner per connection scale better than
`h2` on one connection without losing correctness?

**Status:** flow-control windows only. Nothing depends on this crate and it is
not published. Whether it ever replaces `h2` is a measurement, not a given; see
[Gates](#gates).

[#376]: https://github.com/connectrpc/connect-rust/issues/376

## Method

Each kind of mistake has a tool that catches it. Work runs from top to bottom.

| Layer | Question it answers | Tool | Where |
|---|---|---|---|
| Requirements | Did we consider every rule in the RFC? | [duvet] | `//=` comments, `.duvet/snapshot.txt` |
| Models | Is the design right, before any code? | TLA+ and TLC | `model/` |
| Invariants | Does the code keep the model's rules? | proptest | beside the code |
| Unit tests | Does each rule behave as written? | `#[test]`, written first | beside the code |
| Interleavings | Does the real locking match the model? | loom | with the first shared type |

A passing layer says nothing about the others. In particular, an RFC does not
say "every waiter is woken", so duvet cannot notice a lost wakeup, and TLC checks
the model rather than the Rust.

To add a feature:

1. Find its requirements with `duvet extract` and quote each one in a failing
   test (`type=test`).
2. If tasks share the state, or credit or ordering is involved, model it first.
   Give each property an ID and add it to the table below.
3. Add a broken variant to `model/check.sh` for each bug that the property is
   meant to exclude. A property that has never failed proves nothing.
4. Implement until the tests pass, quoting the requirement where it is met.
5. Run `task h2:spec:update` and review the snapshot diff.

A requirement that does not apply gets a `type=exception` with its reason.

[duvet]: https://github.com/awslabs/duvet

## Ownership

One task owns the connection and everything in it: stream table, HPACK state,
windows, settings. Application tasks never lock connection state. They share two
things with the owner:

- **A cell per stream direction.** Its events, terminal state and waker sit
  behind one lock, and every operation is one critical section.
- **A ready list.** A stream is on it at most once, so its length is bounded by
  the number of live streams and a cancel always fits.

The protocol core does no I/O and reads no clock, so all of it can run under a
simulated network and simulated time.

## Invariants

| ID | Rule | Model | Code |
|---|---|---|---|
| CELL-1 | A clean end is reported only after every event, trailers included | `RecvCell` | not written |
| CELL-2 | A reader never sleeps on something it could consume | `RecvCell` | not written |
| CELL-3 | Every live reader reaches an outcome | `RecvCell` | not written |
| READY-1 | A stream has at most one ready-list entry | `ReadyList` | not written |
| READY-2 | The owner never sleeps while a stream needs it | `ReadyList` | not written |
| READY-3 | Submitted work is taken, and every cancel is acted on | `ReadyList` | not written |
| FLOW-1 | Connection credit is neither created nor lost, cancels included | `FlowControl` | `flow` |
| FLOW-2 | The same for each live stream, across SETTINGS changes | `FlowControl` | `flow` |
| FLOW-3 | Unread data on a stream stays within the largest window advertised | `FlowControl` | `flow` |
| FLOW-4 | A stalled reader cannot stop another stream | `FlowControl` | `flow` |
| FLOW-5 | A sender that respects its windows is never refused | `FlowControl` | `flow` |

Each of these has a broken variant in `model/check.sh` that violates it. They
include the two receive-side bugs found in [h2 PR #917]: ending the stream before
queueing its trailers (CELL-1), and storing the waker after unlocking (CELL-2).

[h2 PR #917]: https://github.com/hyperium/h2/pull/917

### Connection credit goes back on receipt

This is a deliberate difference from `h2`, which returns connection credit only
when the application releases the data. The model shows why: under that rule one
reader that stops can hold the whole connection window, and every other stream
stalls (`flow-control-slow-reader` in `model/check.sh`).

The cost is memory. The connection window no longer bounds unread data; the sum
of the stream windows does. Before this core carries traffic it needs a cap on
that sum, which is neither modelled nor written yet.

## What the models leave out

TLC checks every interleaving, but only of small instances: one stream for
`RecvCell` and two for the others, with a few units of data each. Beyond that:

- Locks are assumed to be sequentially consistent.
- `RecvCell` treats a lost connection as a reset of its one stream. No model
  covers how a failure reaches every stream.
- `FlowControl` changes the initial window once and returns credit one unit at a
  time. The code batches credit, and the property test covers that along with
  repeated changes.
- FLOW-4 assumes that the scheduler serves every stream that can send. The
  scheduler itself is not modelled.
- Padding and timeouts are left out.

## Known gaps in the code

- The connection's receive window stays at 65,535 octets. RFC 9113 lets a
  receiver raise it with WINDOW_UPDATE, and a fair benchmark against `h2` needs
  that.
- Nothing caps unread data across a connection's streams, as described above.

## Gates

The plan for #376 sets these before the crate can carry real traffic:

1. An open-loop benchmark on 16 or more cores still shows that a single `h2`
   connection limits throughput with realistic handler work.
2. The owner task spends at most 3 µs of protocol work per small unary RPC.

If either fails, this stops.

## Commands

| Command | What it does |
|---|---|
| `cargo test -p connectrpc-h2` | Unit and property tests |
| `task h2:model` | Models as designed, and each broken variant (about a minute) |
| `task h2:spec` | Requirement coverage against the snapshot |
| `task h2:spec:update` | Accept new coverage |

CI runs only the first of these so far.
