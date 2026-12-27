//! Protocol violations by the peer, and how far each one reaches.

/// What a protocol error ends (RFC 9113 section 5.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Only the stream: send RST_STREAM and carry on.
    Stream,
    /// The whole connection: send GOAWAY and close.
    Connection,
}

/// Error codes from RFC 9113 section 7. Only those in use so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
#[non_exhaustive]
pub enum ErrorCode {
    /// PROTOCOL_ERROR
    Protocol = 0x01,
    /// FLOW_CONTROL_ERROR
    FlowControl = 0x03,
}

/// The peer broke the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolError {
    /// What has to be torn down.
    pub scope: Scope,
    /// The code to send to the peer.
    pub code: ErrorCode,
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let scope = match self.scope {
            Scope::Stream => "stream",
            Scope::Connection => "connection",
        };
        let code = match self.code {
            ErrorCode::Protocol => "PROTOCOL_ERROR",
            ErrorCode::FlowControl => "FLOW_CONTROL_ERROR",
        };
        write!(f, "HTTP/2 {scope} error: {code}")
    }
}

impl std::error::Error for ProtocolError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names_the_scope_and_the_code() {
        let error = |scope, code| ProtocolError { scope, code }.to_string();
        assert_eq!(
            error(Scope::Stream, ErrorCode::Protocol),
            "HTTP/2 stream error: PROTOCOL_ERROR"
        );
        assert_eq!(
            error(Scope::Connection, ErrorCode::FlowControl),
            "HTTP/2 connection error: FLOW_CONTROL_ERROR"
        );
    }
}
