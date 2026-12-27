//! Flow-control windows (RFC 9113 sections 5.2 and 6.9).
//!
//! Every window exists at one [`Level`]. The level is part of the type, so a
//! stream window cannot be passed where the connection window belongs, and
//! operations that only make sense for one level exist only there.
//!
//! `model/FlowControl.tla` models these rules:
//!
//! - DATA is charged to both windows or to neither ([`claim`]).
//! - Connection credit goes back when DATA arrives, stream credit when the
//!   application reads it ([`receive_data`], [`RecvWindow::release`]). A
//!   reader that stalls then holds up its own stream and no other.

use std::marker::PhantomData;
use std::num::NonZeroU32;

use crate::error::{ErrorCode, ProtocolError, Scope};

mod level {
    pub trait Sealed {}
    impl Sealed for super::StreamLevel {}
    impl Sealed for super::ConnectionLevel {}
}

/// Whether a window belongs to a stream or to the connection.
pub trait Level: level::Sealed {
    /// What an error on a window at this level ends.
    const SCOPE: Scope;
}

/// Marks a window that covers one stream.
#[derive(Clone, Copy, Debug)]
pub enum StreamLevel {}

/// Marks the window that covers the whole connection.
#[derive(Clone, Copy, Debug)]
pub enum ConnectionLevel {}

impl Level for StreamLevel {
    const SCOPE: Scope = Scope::Stream;
}

impl Level for ConnectionLevel {
    const SCOPE: Scope = Scope::Connection;
}

/// A window size that is legal on the wire: 0 to 2^31-1 octets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSize(u32);

impl WindowSize {
    /// The largest window either side may hold.
    pub const MAX: Self = Self((1 << 31) - 1);
    /// The size of every window before any SETTINGS or WINDOW_UPDATE.
    pub const DEFAULT: Self = Self(65_535);

    /// A window of `octets`, or `None` above [`Self::MAX`].
    pub const fn new(octets: u32) -> Option<Self> {
        if octets <= Self::MAX.0 {
            Some(Self(octets))
        } else {
            None
        }
    }

    /// Checks a SETTINGS_INITIAL_WINDOW_SIZE value that the peer sent.
    ///
    /// # Errors
    ///
    /// A connection error of type FLOW_CONTROL_ERROR above [`Self::MAX`].
    pub fn from_setting(value: u32) -> Result<Self, ProtocolError> {
        //= https://www.rfc-editor.org/rfc/rfc9113#section-6.5.2
        //# Values above the maximum flow-control window size of 2^31-1 MUST
        //# be treated as a connection error (Section 5.4.1) of type
        //# FLOW_CONTROL_ERROR.
        Self::new(value).ok_or(flow_control_error(Scope::Connection))
    }

    /// The size in octets.
    pub fn get(self) -> u32 {
        self.0
    }
}

fn flow_control_error(scope: Scope) -> ProtocolError {
    ProtocolError {
        scope,
        code: ErrorCode::FlowControl,
    }
}

/// How much we may still send: the window as the peer advertised it.
#[derive(Debug)]
pub struct SendWindow<L> {
    /// The peer's initial size, which later changes are measured from.
    initial: WindowSize,
    /// What we may still send. Negative after a reduction.
    available: i64,
    level: PhantomData<L>,
}

impl SendWindow<StreamLevel> {
    /// A window for a new stream, at the peer's current initial size.
    pub fn for_stream(initial: WindowSize) -> Self {
        Self::with_initial(initial)
    }

    /// Applies the peer's new SETTINGS_INITIAL_WINDOW_SIZE. Like
    /// [`increase`](Self::increase), this can unblock a waiting stream.
    ///
    /// # Errors
    ///
    /// A connection error of type FLOW_CONTROL_ERROR if the window would
    /// exceed [`WindowSize::MAX`].
    pub fn adjust_initial(&mut self, new: WindowSize) -> Result<(), ProtocolError> {
        //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.2
        //# When the
        //# value of SETTINGS_INITIAL_WINDOW_SIZE changes, a receiver MUST adjust
        //# the size of all stream flow-control windows that it maintains by the
        //# difference between the new value and the old value.
        let adjusted = self.available + i64::from(new.0) - i64::from(self.initial.0);

        //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.2
        //# An endpoint MUST treat a change to SETTINGS_INITIAL_WINDOW_SIZE that
        //# causes any flow-control window to exceed the maximum size as a
        //# connection error (Section 5.4.1) of type FLOW_CONTROL_ERROR.
        if adjusted > i64::from(WindowSize::MAX.0) {
            return Err(flow_control_error(Scope::Connection));
        }
        self.available = adjusted;
        self.initial = new;
        Ok(())
    }
}

impl SendWindow<ConnectionLevel> {
    /// The connection's window. It always starts at [`WindowSize::DEFAULT`].
    pub fn for_connection() -> Self {
        Self::with_initial(WindowSize::DEFAULT)
    }
}

impl<L: Level> SendWindow<L> {
    fn with_initial(initial: WindowSize) -> Self {
        Self {
            initial,
            available: i64::from(initial.0),
            level: PhantomData,
        }
    }

    /// Octets that may be sent now. Zero while the window is negative.
    pub fn available(&self) -> u32 {
        //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.2
        //# A sender MUST
        //# track the negative flow-control window and MUST NOT send new flow-
        //# controlled frames until it receives WINDOW_UPDATE frames that cause
        //# the flow-control window to become positive.
        u32::try_from(self.available).unwrap_or(0)
    }

    /// Applies the 31-bit increment from a WINDOW_UPDATE frame. The caller has
    /// already cleared the reserved bit.
    ///
    /// # Errors
    ///
    /// At this window's level: PROTOCOL_ERROR for a zero increment,
    /// FLOW_CONTROL_ERROR if the window would exceed [`WindowSize::MAX`].
    pub fn increase(&mut self, increment: u32) -> Result<(), ProtocolError> {
        //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9
        //# A receiver MUST treat the receipt of a WINDOW_UPDATE frame with a
        //# flow-control window increment of 0 as a stream error (Section 5.4.2)
        //# of type PROTOCOL_ERROR; errors on the connection flow-control window
        //# MUST be treated as a connection error (Section 5.4.1).
        if increment == 0 {
            return Err(ProtocolError {
                scope: L::SCOPE,
                code: ErrorCode::Protocol,
            });
        }

        //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.1
        //# A sender MUST NOT allow a flow-control window to exceed 2^31-1
        //# octets.  If a sender receives a WINDOW_UPDATE that causes a flow-
        //# control window to exceed this maximum, it MUST terminate either the
        //# stream or the connection, as appropriate.
        let increased = self.available + i64::from(increment);
        if increased > i64::from(WindowSize::MAX.0) {
            return Err(flow_control_error(L::SCOPE));
        }
        self.available = increased;
        Ok(())
    }
}

/// Charges both windows for up to `want` octets of DATA.
///
/// Returns how many were charged: the most that both windows allow. The caller
/// sends exactly that many, so cap `want` at the peer's SETTINGS_MAX_FRAME_SIZE
/// first and include the Pad Length octet and any padding in it.
///
/// Zero means that the stream has to wait. If `connection.available()` is zero
/// it waits for the connection, otherwise for its own window. An empty DATA
/// frame needs no room and is sent without a claim.
#[must_use = "the octets are already charged to both windows"]
pub fn claim(
    connection: &mut SendWindow<ConnectionLevel>,
    stream: &mut SendWindow<StreamLevel>,
    want: u32,
) -> u32 {
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.1
    //# The sender MUST NOT
    //# send a flow-controlled frame with a length that exceeds the space
    //# available in either of the flow-control windows advertised by the
    //# receiver.
    let len = want.min(connection.available()).min(stream.available());
    connection.available -= i64::from(len);
    stream.available -= i64::from(len);
    len
}

/// How much the peer may still send us, and the credit we owe it.
#[derive(Debug)]
pub struct RecvWindow<L> {
    // `available + held + owed == size`, always.
    /// The size the peer has acknowledged.
    size: WindowSize,
    /// What the peer may still send. Negative after a reduction.
    available: i64,
    /// Received, and not yet read by the application.
    held: i64,
    /// Read, and not yet returned to the peer in a WINDOW_UPDATE.
    owed: i64,
    level: PhantomData<L>,
}

impl RecvWindow<StreamLevel> {
    /// A window for a new stream, at our acknowledged initial size.
    pub fn for_stream(initial: WindowSize) -> Self {
        Self::with_size(initial)
    }

    /// Applies our new SETTINGS_INITIAL_WINDOW_SIZE.
    ///
    /// Call this when the peer acknowledges the SETTINGS frame, not when we
    /// send it: until then the peer may still fill the old window.
    ///
    /// Returns the increment to send in a WINDOW_UPDATE frame, if one is due.
    /// A smaller window makes credit due sooner, and the peer may have no other
    /// way to continue.
    #[must_use = "the peer never gets this credit unless it is sent"]
    pub fn adjust_initial(&mut self, new: WindowSize) -> Option<NonZeroU32> {
        //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.3
        //# However, the receiver
        //# MUST be prepared to receive data that exceeds this window size, since
        //# the sender might send data that exceeds the lower limit prior to
        //# processing the SETTINGS frame.
        self.available += i64::from(new.0) - i64::from(self.size.0);
        self.size = new;
        self.take_due()
    }

    /// Records that `len` octets no longer take up space.
    ///
    /// For data, that is when the application reads it. The Pad Length octet
    /// and the padding count too, and nobody reads them, so release those as
    /// soon as the frame is accepted. A frame that [`receive_data`] refused has
    /// nothing to release.
    ///
    /// Returns the increment to send in a WINDOW_UPDATE frame, if one is due.
    ///
    /// # Panics
    ///
    /// If `len` is more than was received and not yet released. Returning
    /// credit that the peer never spent would corrupt the window.
    #[must_use = "the peer never gets this credit unless it is sent"]
    pub fn release(&mut self, len: u32) -> Option<NonZeroU32> {
        let len = i64::from(len);
        assert!(len <= self.held, "released more than was received");
        self.held -= len;
        self.owed += len;
        self.take_due()
    }
}

impl RecvWindow<ConnectionLevel> {
    /// The connection's window. It always starts at [`WindowSize::DEFAULT`].
    pub fn for_connection() -> Self {
        Self::with_size(WindowSize::DEFAULT)
    }

    /// The increment to send in a WINDOW_UPDATE frame, if one is due.
    ///
    /// Check after every [`receive_data`], including one that returned a stream
    /// error: that frame used up connection credit all the same.
    #[must_use = "the peer never gets this credit unless it is sent"]
    pub fn take_update(&mut self) -> Option<NonZeroU32> {
        self.take_due()
    }
}

impl<L: Level> RecvWindow<L> {
    fn with_size(size: WindowSize) -> Self {
        Self {
            size,
            available: i64::from(size.0),
            held: 0,
            owed: 0,
            level: PhantomData,
        }
    }

    fn receive(&mut self, len: i64) -> Result<(), ProtocolError> {
        // `max(0)`: an empty frame is fine even when the window is negative.
        //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9.1
        //# Frames with zero length with the END_STREAM flag set (that
        //# is, an empty DATA frame) MAY be sent if there is no available space
        //# in either flow-control window.
        if len > self.available.max(0) {
            return Err(flow_control_error(L::SCOPE));
        }
        self.available -= len;
        Ok(())
    }

    /// Takes the credit to return now. Less than half a window is kept back, to
    /// avoid tiny updates; if nothing is held, the peer then has the other half.
    fn take_due(&mut self) -> Option<NonZeroU32> {
        if self.owed * 2 < i64::from(self.size.0) {
            return None;
        }
        let increment = u32::try_from(self.owed).ok().and_then(NonZeroU32::new)?;
        self.available += self.owed;
        self.owed = 0;
        Some(increment)
    }
}

/// Accounts for a DATA frame whose payload is `len` octets, counting the Pad
/// Length octet and the padding.
///
/// Pass `None` for a stream that was reset or is otherwise gone.
///
/// # Errors
///
/// FLOW_CONTROL_ERROR if the peer overran a window. If only the stream's was
/// overrun it is a stream error, and the connection has been charged and may owe
/// an update.
pub fn receive_data(
    connection: &mut RecvWindow<ConnectionLevel>,
    stream: Option<&mut RecvWindow<StreamLevel>>,
    len: u32,
) -> Result<(), ProtocolError> {
    let len = i64::from(len);
    //= https://www.rfc-editor.org/rfc/rfc9113#section-6.9
    //# A receiver that receives a flow-controlled frame MUST always account
    //# for its contribution against the connection flow-control window,
    //# unless the receiver treats this as a connection error
    //# (Section 5.4.1).
    connection.receive(len)?;
    connection.owed += len;

    if let Some(stream) = stream {
        stream.receive(len)?;
        stream.held += len;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
