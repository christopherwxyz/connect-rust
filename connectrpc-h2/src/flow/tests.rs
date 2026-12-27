use std::collections::VecDeque;

use proptest::prelude::*;

use super::*;

const MAX: u32 = WindowSize::MAX.0;

fn size(octets: u32) -> WindowSize {
    WindowSize::from_setting(octets).unwrap()
}

fn error(scope: Scope, code: ErrorCode) -> Result<(), ProtocolError> {
    Err(ProtocolError { scope, code })
}

#[test]
fn windows_start_at_the_default_size() {
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.2
    //= type=test
    //# When an HTTP/2 connection is first established, new streams are
    //# created with an initial flow-control window size of 65,535 octets.
    //# The connection flow-control window is also 65,535 octets.
    assert_eq!(SendWindow::for_connection().available(), 65_535);
    assert_eq!(
        SendWindow::for_stream(WindowSize::DEFAULT).available(),
        65_535
    );
    let mut connection = RecvWindow::for_connection();
    assert_eq!(receive_data(&mut connection, None, 65_535), Ok(()));
}

#[test]
fn an_initial_size_above_the_maximum_is_a_connection_error() {
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.5.2
    //= type=test
    //# Values above the maximum flow-control window size of 2^31-1 MUST
    //# be treated as a connection error (Section 5.4.1) of type
    //# FLOW_CONTROL_ERROR.
    assert_eq!(size(MAX).get(), MAX);
    let expected = error(Scope::Connection, ErrorCode::FlowControl);
    assert_eq!(WindowSize::from_setting(MAX + 1).map(drop), expected);
    assert_eq!(WindowSize::from_setting(u32::MAX).map(drop), expected);
}

#[test]
fn a_claim_never_exceeds_either_window() {
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.1
    //= type=test
    //# The sender MUST NOT
    //# send a flow-controlled frame with a length that exceeds the space
    //# available in either of the flow-control windows advertised by the
    //# receiver.
    let mut connection = SendWindow::for_connection();
    let mut small = SendWindow::for_stream(size(100));
    assert_eq!(claim(&mut connection, &mut small, 40), 40);
    assert_eq!(claim(&mut connection, &mut small, 4_000), 60);
    assert_eq!(claim(&mut connection, &mut small, 1), 0);
    assert_eq!(connection.available(), 65_435);

    let mut large = SendWindow::for_stream(size(MAX));
    assert_eq!(claim(&mut connection, &mut large, MAX), 65_435);
    assert_eq!(claim(&mut connection, &mut large, 1), 0);
    assert_eq!(large.available(), MAX - 65_435);
}

#[test]
fn a_zero_increment_is_an_error_at_the_windows_own_level() {
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9
    //= type=test
    //# A receiver MUST treat the receipt of a WINDOW_UPDATE frame with a
    //# flow-control window increment of 0 as a stream error (Section 5.4.2)
    //# of type PROTOCOL_ERROR; errors on the connection flow-control window
    //# MUST be treated as a connection error (Section 5.4.1).
    assert_eq!(
        SendWindow::for_stream(WindowSize::DEFAULT).increase(0),
        error(Scope::Stream, ErrorCode::Protocol)
    );
    assert_eq!(
        SendWindow::for_connection().increase(0),
        error(Scope::Connection, ErrorCode::Protocol)
    );
}

#[test]
fn an_increment_past_the_maximum_is_an_error_at_the_windows_own_level() {
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.1
    //= type=test
    //# A sender MUST NOT allow a flow-control window to exceed 2^31-1
    //# octets.  If a sender receives a WINDOW_UPDATE that causes a flow-
    //# control window to exceed this maximum, it MUST terminate either the
    //# stream or the connection, as appropriate.
    let mut stream = SendWindow::for_stream(size(MAX - 5));
    assert_eq!(stream.increase(5), Ok(()));
    assert_eq!(
        stream.increase(1),
        error(Scope::Stream, ErrorCode::FlowControl)
    );
    assert_eq!(stream.available(), MAX);

    let mut connection = SendWindow::for_connection();
    assert_eq!(connection.increase(MAX - 65_535), Ok(()));
    assert_eq!(
        connection.increase(1),
        error(Scope::Connection, ErrorCode::FlowControl)
    );
    assert_eq!(connection.available(), MAX);
}

#[test]
fn a_smaller_initial_size_can_make_the_window_negative() {
    // The worked example from the end of section 6.9.2.
    let mut connection = SendWindow::for_connection();
    let mut stream = SendWindow::for_stream(size(60_000));
    assert_eq!(claim(&mut connection, &mut stream, 60_000), 60_000);
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.2
    //= type=test
    //# When the
    //# value of SETTINGS_INITIAL_WINDOW_SIZE changes, a receiver MUST adjust
    //# the size of all stream flow-control windows that it maintains by the
    //# difference between the new value and the old value.
    assert_eq!(stream.adjust_initial(size(16_000)), Ok(()));

    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.2
    //= type=test
    //# A sender MUST
    //# track the negative flow-control window and MUST NOT send new flow-
    //# controlled frames until it receives WINDOW_UPDATE frames that cause
    //# the flow-control window to become positive.
    assert_eq!(stream.increase(44_000), Ok(()));
    assert_eq!(stream.available(), 0);
    assert_eq!(claim(&mut connection, &mut stream, 1), 0);
    assert_eq!(connection.available(), 5_535);
    assert_eq!(stream.increase(1), Ok(()));
    assert_eq!(claim(&mut connection, &mut stream, 10), 1);
}

#[test]
fn an_initial_size_that_overflows_a_window_is_a_connection_error() {
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.2
    //= type=test
    //# An endpoint MUST treat a change to SETTINGS_INITIAL_WINDOW_SIZE that
    //# causes any flow-control window to exceed the maximum size as a
    //# connection error (Section 5.4.1) of type FLOW_CONTROL_ERROR.
    let mut stream = SendWindow::for_stream(size(10));
    assert_eq!(stream.increase(1), Ok(()));
    assert_eq!(
        stream.adjust_initial(size(MAX)),
        error(Scope::Connection, ErrorCode::FlowControl)
    );
    assert_eq!(stream.available(), 11);
}

#[test]
fn an_overrun_is_reported_for_the_window_that_was_overrun() {
    let mut connection = RecvWindow::for_connection();
    let mut stream = RecvWindow::for_stream(size(10));
    assert_eq!(
        receive_data(&mut connection, Some(&mut stream), 11),
        error(Scope::Stream, ErrorCode::FlowControl)
    );
    assert_eq!(
        receive_data(&mut connection, Some(&mut stream), 65_535),
        error(Scope::Connection, ErrorCode::FlowControl)
    );
    // Neither attempt used up the stream's own window.
    assert_eq!(receive_data(&mut connection, Some(&mut stream), 10), Ok(()));
}

#[test]
fn data_counts_against_the_connection_even_when_the_stream_cannot_take_it() {
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9
    //= type=test
    //# A receiver that receives a flow-controlled frame MUST always account
    //# for its contribution against the connection flow-control window,
    //# unless the receiver treats this as a connection error
    //# (Section 5.4.1).
    let mut connection = RecvWindow::for_connection();
    let mut stream = RecvWindow::for_stream(size(0));
    assert_eq!(receive_data(&mut connection, None, 30_000), Ok(()));
    assert!(receive_data(&mut connection, Some(&mut stream), 30_000).is_err());
    assert_eq!(connection.available, 5_535);
    assert_eq!(connection.take_update(), NonZeroU32::new(60_000));
    assert_eq!(connection.available, 65_535);
}

#[test]
fn an_empty_frame_is_accepted_whatever_the_window() {
    let mut connection = RecvWindow::for_connection();
    let mut stream = RecvWindow::for_stream(size(60_000));
    assert_eq!(
        receive_data(&mut connection, Some(&mut stream), 60_000),
        Ok(())
    );
    assert_eq!(stream.adjust_initial(size(16_000)), None);
    assert_eq!(stream.available, -44_000);
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.1
    //= type=test
    //# Frames with zero length with the END_STREAM flag set (that
    //# is, an empty DATA frame) MAY be sent if there is no available space
    //# in either flow-control window.
    assert_eq!(receive_data(&mut connection, Some(&mut stream), 0), Ok(()));
}

#[test]
fn stream_credit_waits_for_the_application_and_then_for_half_a_window() {
    let mut connection = RecvWindow::for_connection();
    let mut stream = RecvWindow::for_stream(size(100));
    assert_eq!(
        receive_data(&mut connection, Some(&mut stream), 100),
        Ok(())
    );
    assert_eq!(stream.release(49), None);
    assert_eq!(stream.release(1), NonZeroU32::new(50));
    assert_eq!(stream.release(49), None);
}

#[test]
fn shrinking_a_window_returns_credit_that_was_being_kept_back() {
    let mut connection = RecvWindow::for_connection();
    let mut stream = RecvWindow::for_stream(WindowSize::DEFAULT);
    assert_eq!(
        receive_data(&mut connection, Some(&mut stream), 30_000),
        Ok(())
    );
    assert_eq!(stream.release(30_000), None);
    // Everything is read and the window is about to go negative, so no later
    // event on this stream could return the credit.
    assert_eq!(stream.adjust_initial(size(16_000)), NonZeroU32::new(30_000));
    assert_eq!(stream.available, 16_000);
}

#[test]
#[should_panic(expected = "released more than was received")]
fn releasing_more_than_was_received_panics() {
    let _ = RecvWindow::for_stream(size(10)).release(1);
}

/// One step of either peer, or of the network.
///
/// This checks the FLOW rules of `FlowControl.tla` on the real types. Unlike the
/// model it resizes windows many times and batches credit; and its sender keeps
/// going after a cancel, as one does that has not seen the RST_STREAM yet.
#[derive(Clone, Debug)]
enum Step {
    Send { stream: usize, want: u32 },
    DeliverData,
    DeliverBack,
    Read { stream: usize, len: u32 },
    Cancel { stream: usize },
    Resize(u32),
}

fn step() -> impl Strategy<Value = Step> {
    let stream = 0..STREAMS;
    prop_oneof![
        4 => (stream.clone(), prop_oneof![1 => Just(0), 9 => 1..40_000u32])
            .prop_map(|(stream, want)| Step::Send { stream, want }),
        4 => Just(Step::DeliverData),
        4 => Just(Step::DeliverBack),
        3 => (stream.clone(), 1..40_000u32)
            .prop_map(|(stream, len)| Step::Read { stream, len }),
        1 => stream.prop_map(|stream| Step::Cancel { stream }),
        1 => (0..100_000u32).prop_map(Step::Resize),
    ]
}

const STREAMS: usize = 3;

/// What travels from the receiver of DATA back to its sender.
enum Back {
    Connection(NonZeroU32),
    Stream(usize, NonZeroU32),
    Settings(WindowSize),
}

/// Two peers joined by a pair of ordered queues, DATA going one way.
struct Link {
    tx: (SendWindow<ConnectionLevel>, Vec<SendWindow<StreamLevel>>),
    tx_initial: WindowSize,
    rx: (
        RecvWindow<ConnectionLevel>,
        Vec<Option<RecvWindow<StreamLevel>>>,
    ),
    data: VecDeque<(usize, u32)>,
    /// SETTINGS acknowledgements, each with the number of DATA frames that are
    /// still ahead of it.
    acks: VecDeque<(usize, WindowSize)>,
    back: VecDeque<Back>,
    /// The largest stream window ever advertised.
    largest: u32,
}

impl Link {
    fn new() -> Self {
        let initial = WindowSize::DEFAULT;
        Self {
            tx: (
                SendWindow::for_connection(),
                (0..STREAMS)
                    .map(|_| SendWindow::for_stream(initial))
                    .collect(),
            ),
            tx_initial: initial,
            rx: (
                RecvWindow::for_connection(),
                (0..STREAMS)
                    .map(|_| Some(RecvWindow::for_stream(initial)))
                    .collect(),
            ),
            data: VecDeque::new(),
            acks: VecDeque::new(),
            back: VecDeque::new(),
            largest: initial.0,
        }
    }

    fn apply(&mut self, step: Step) {
        match step {
            Step::Send { stream, want } => {
                let len = claim(&mut self.tx.0, &mut self.tx.1[stream], want);
                // Zero octets asked for is an empty frame, which is always allowed.
                if len > 0 || want == 0 {
                    self.data.push_back((stream, len));
                }
            }
            Step::DeliverData => {
                self.deliver_acks();
                if let Some((stream, len)) = self.data.pop_front() {
                    for ack in &mut self.acks {
                        ack.0 -= 1;
                    }
                    // A sender that respects its windows never overruns ours.
                    receive_data(&mut self.rx.0, self.rx.1[stream].as_mut(), len).unwrap();
                    let credit = self.rx.0.take_update();
                    self.back.extend(credit.map(Back::Connection));
                }
                self.deliver_acks();
            }
            Step::DeliverBack => match self.back.pop_front() {
                Some(Back::Connection(credit)) => self.tx.0.increase(credit.get()).unwrap(),
                Some(Back::Stream(stream, credit)) => {
                    self.tx.1[stream].increase(credit.get()).unwrap();
                }
                Some(Back::Settings(new)) => {
                    for window in &mut self.tx.1 {
                        window.adjust_initial(new).unwrap();
                    }
                    self.tx_initial = new;
                    self.acks.push_back((self.data.len(), new));
                }
                None => {}
            },
            Step::Read { stream, len } => {
                if let Some(window) = &mut self.rx.1[stream] {
                    let credit = window.release(len.min(window.held as u32));
                    self.back
                        .extend(credit.map(|credit| Back::Stream(stream, credit)));
                }
            }
            Step::Cancel { stream } => self.rx.1[stream] = None,
            Step::Resize(octets) => {
                self.largest = self.largest.max(octets);
                self.back.push_back(Back::Settings(size(octets)));
            }
        }
    }

    fn deliver_acks(&mut self) {
        while let Some((0, new)) = self.acks.front().copied() {
            self.acks.pop_front();
            for (stream, window) in self.rx.1.iter_mut().enumerate() {
                let credit = window.as_mut().and_then(|w| w.adjust_initial(new));
                self.back
                    .extend(credit.map(|credit| Back::Stream(stream, credit)));
            }
        }
    }

    /// FLOW-1 and FLOW-2: what each side believes differs only by what is
    /// still in flight. FLOW-3: unread data is bounded. FLOW-5 is the `unwrap`
    /// on every `receive_data` above.
    fn check_credit(&self) {
        let returning: i64 = self
            .back
            .iter()
            .map(|b| match b {
                Back::Connection(credit) => i64::from(credit.get()),
                _ => 0,
            })
            .sum();
        let sent: i64 = self.data.iter().map(|&(_, len)| i64::from(len)).sum();
        assert_eq!(self.tx.0.available + sent + returning, self.rx.0.available);

        for (stream, rx) in self.rx.1.iter().enumerate() {
            let Some(rx) = rx else { continue };
            assert_eq!(rx.available + rx.held + rx.owed, i64::from(rx.size.0));
            assert!(rx.held <= i64::from(self.largest));
            let returning: i64 = self
                .back
                .iter()
                .map(|b| match b {
                    Back::Stream(s, credit) if *s == stream => i64::from(credit.get()),
                    _ => 0,
                })
                .sum();
            let sent: i64 = self
                .data
                .iter()
                .filter(|(s, _)| *s == stream)
                .map(|&(_, len)| i64::from(len))
                .sum();
            // The sender's size runs ahead of ours until our side sees the ack.
            let ahead = i64::from(self.tx_initial.0) - i64::from(rx.size.0);
            assert_eq!(
                self.tx.1[stream].available + sent + returning - ahead,
                rx.available
            );
        }
    }

    fn drain(&mut self) {
        // Nobody sends or reads here, so what is in flight has to run out. A
        // bound turns credit that keeps coming back into a failure, not a hang.
        for _ in 0..10_000 {
            if self.data.is_empty() && self.acks.is_empty() && self.back.is_empty() {
                return;
            }
            self.apply(Step::DeliverData);
            self.apply(Step::DeliverBack);
        }
        panic!("credit keeps circulating with nothing being sent or read");
    }
}

proptest! {
    // `Resize` shrinks the window while DATA is on its way, and `apply` unwraps
    // every receive.
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.3
    //= type=test
    //# However, the receiver
    //# MUST be prepared to receive data that exceeds this window size, since
    //# the sender might send data that exceeds the lower limit prior to
    //# processing the SETTINGS frame.
    #[test]
    fn credit_is_conserved_and_never_stranded(steps in prop::collection::vec(step(), 1..200)) {
        let mut link = Link::new();
        for step in steps {
            link.apply(step);
            link.check_credit();
        }

        // FLOW-4: with everything delivered and nobody reading, the connection
        // still has room, whatever the stalled streams hold.
        link.drain();
        link.check_credit();
        prop_assert!(link.tx.0.available() > 0);
        for stream in 0..STREAMS {
            if link.tx.1[stream].available() > 0 {
                link.apply(Step::Send { stream, want: 1 });
                prop_assert_eq!(link.data.back(), Some(&(stream, 1)));
            }
        }
        link.drain();

        // Once the application catches up, every live stream has room too.
        for stream in 0..STREAMS {
            link.apply(Step::Read { stream, len: u32::MAX });
        }
        link.drain();
        link.check_credit();
        for (tx, rx) in link.tx.1.iter().zip(&link.rx.1) {
            if let Some(rx) = rx && rx.size.0 > 0 {
                prop_assert!(tx.available() > 0);
            }
        }
    }
}
