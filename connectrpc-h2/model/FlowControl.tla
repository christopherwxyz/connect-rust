---------------------------- MODULE FlowControl -----------------------------
(***************************************************************************)
(* DATA in one direction, flow-control credit in the other, for two        *)
(* streams on one connection (RFC 9113 sections 5.2 and 6.9). One unit     *)
(* stands for a block of octets. Both directions are ordered, like TCP.    *)
(*                                                                         *)
(* Design rules being checked:                                             *)
(*  - connection credit is returned when DATA is RECEIVED, stream credit   *)
(*    when the application READS it;                                       *)
(*  - the receiver applies its own new SETTINGS_INITIAL_WINDOW_SIZE when   *)
(*    the sender ACKNOWLEDGES it.                                          *)
(***************************************************************************)
EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Slow, Fast,        \* the reader of Slow may never read
    Units,             \* units each stream wants to send
    ConnInit,          \* initial connection window
    StreamInit,        \* initial stream window
    NewInit,           \* what one SETTINGS frame changes StreamInit to
    Bug                \* "none", or one of:
                       \*   "credit-on-read": connection credit waits for the
                       \*       reader. Legal, and what h2 does.
                       \*   "leak-on-cancel": late DATA on a cancelled stream
                       \*       is not credited to the connection
                       \*   "drop-stream-credit": reading returns no credit
                       \*   "ignore-stream-window": the sender does not look
                       \*   "resize-early": apply our SETTINGS when sending it
                       \*   "reject-empty": refuse an empty frame when the
                       \*       window is negative

Streams == {Slow, Fast}
NoStream == "none"
Resize == NewInit - StreamInit
CreditOnRead == Bug = "credit-on-read"

VARIABLES
    connWin, streamWin, toSend, ended, stopped,   \* sender
    wire,                                  \* DATA and SETTINGS acks in flight
    back,                                  \* credit, SETTINGS, RST in flight
    recvWin, buf, read, cancelled,         \* receiver
    resized,                               \* "no", "sent", "applied"
    refused                                \* streams refused for an overrun

vars == <<connWin, streamWin, toSend, ended, stopped, wire, back, recvWin,
          buf, read, cancelled, resized, refused>>

Msg(k, s) == [kind |-> k, stream |-> s]
Largest == IF Resize > 0 THEN StreamInit + Resize ELSE StreamInit

TypeOK ==
    /\ connWin \in 0..ConnInit
    /\ streamWin \in [Streams -> Int] /\ recvWin \in [Streams -> Int]
    /\ toSend \in [Streams -> 0..Units]
    /\ ended \in [Streams -> BOOLEAN]
    /\ stopped \in [Streams -> BOOLEAN] /\ cancelled \in [Streams -> BOOLEAN]
    /\ wire \in Seq([kind : {"data", "end", "ack"},
                     stream : Streams \cup {NoStream}])
    /\ back \in Seq([kind : {"conn", "stream", "settings", "rst"},
                     stream : Streams \cup {NoStream}])
    /\ buf \in [Streams -> Nat] /\ read \in [Streams -> 0..Units]
    /\ resized \in {"no", "sent", "applied"} /\ refused \subseteq Streams

Init ==
    /\ connWin = ConnInit
    /\ streamWin = [s \in Streams |-> StreamInit]
    /\ recvWin = [s \in Streams |-> StreamInit]
    /\ toSend = [s \in Streams |-> Units]
    /\ ended = [s \in Streams |-> FALSE]
    /\ stopped = [s \in Streams |-> FALSE]
    /\ wire = <<>> /\ back = <<>>
    /\ buf = [s \in Streams |-> 0] /\ read = [s \in Streams |-> 0]
    /\ cancelled = [s \in Streams |-> FALSE]
    /\ resized = "no" /\ refused = {}

----------------------------------------------------------------------------
(* Sender *)

Send(s) ==
    /\ toSend[s] > 0 /\ ~stopped[s] /\ connWin > 0
    /\ streamWin[s] > 0 \/ Bug = "ignore-stream-window"
    /\ connWin' = connWin - 1
    /\ streamWin' = [streamWin EXCEPT ![s] = @ - 1]
    /\ toSend' = [toSend EXCEPT ![s] = @ - 1]
    /\ wire' = Append(wire, Msg("data", s))
    /\ UNCHANGED <<ended, stopped, back, recvWin, buf, read, cancelled,
                   resized, refused>>

\* An empty DATA frame with END_STREAM. It needs no window.
End(s) ==
    /\ toSend[s] = 0 /\ ~ended[s] /\ ~stopped[s]
    /\ ended' = [ended EXCEPT ![s] = TRUE]
    /\ wire' = Append(wire, Msg("end", s))
    /\ UNCHANGED <<connWin, streamWin, toSend, stopped, back, recvWin, buf,
                   read, cancelled, resized, refused>>

ReceiveBack ==
    /\ back # <<>>
    /\ LET m == Head(back) IN
        /\ connWin' = IF m.kind = "conn" THEN connWin + 1 ELSE connWin
        /\ streamWin' =
             CASE m.kind = "stream"   -> [streamWin EXCEPT ![m.stream] = @ + 1]
               [] m.kind = "settings" -> [s \in Streams |-> streamWin[s] + Resize]
               [] OTHER               -> streamWin
        /\ stopped' = IF m.kind = "rst"
                        THEN [stopped EXCEPT ![m.stream] = TRUE] ELSE stopped
        /\ wire' = IF m.kind = "settings"
                     THEN Append(wire, Msg("ack", NoStream)) ELSE wire
    /\ back' = Tail(back)
    /\ UNCHANGED <<toSend, ended, recvWin, buf, read, cancelled, resized, refused>>

----------------------------------------------------------------------------
(* Receiver *)

ReceiveData ==
    /\ wire # <<>> /\ Head(wire).kind = "data"
    /\ LET s == Head(wire).stream
           credit == IF cancelled[s] THEN Bug # "leak-on-cancel" ELSE ~CreditOnRead
       IN
        /\ back' = IF credit THEN Append(back, Msg("conn", NoStream)) ELSE back
        /\ IF cancelled[s]
             THEN UNCHANGED <<buf, recvWin, refused>>
             ELSE /\ buf' = [buf EXCEPT ![s] = @ + 1]
                  /\ recvWin' = [recvWin EXCEPT ![s] = @ - 1]
                  /\ refused' = IF recvWin[s] < 1 THEN refused \cup {s} ELSE refused
    /\ wire' = Tail(wire)
    /\ UNCHANGED <<connWin, streamWin, toSend, ended, stopped, read, cancelled,
                   resized>>

ReceiveEnd ==
    /\ wire # <<>> /\ Head(wire).kind = "end"
    /\ LET s == Head(wire).stream IN
        refused' = IF Bug = "reject-empty" /\ ~cancelled[s] /\ recvWin[s] < 0
                     THEN refused \cup {s} ELSE refused
    /\ wire' = Tail(wire)
    /\ UNCHANGED <<connWin, streamWin, toSend, ended, stopped, back, recvWin,
                   buf, read, cancelled, resized>>

ApplyResize == recvWin' = [s \in Streams |-> recvWin[s] + Resize]

ReceiveAck ==
    /\ wire # <<>> /\ Head(wire).kind = "ack"
    /\ IF resized = "sent" THEN ApplyResize ELSE UNCHANGED recvWin
    /\ resized' = "applied" /\ wire' = Tail(wire)
    /\ UNCHANGED <<connWin, streamWin, toSend, ended, stopped, back, buf, read,
                   cancelled, refused>>

Read(s) ==
    /\ buf[s] > 0 /\ ~cancelled[s]
    /\ buf' = [buf EXCEPT ![s] = @ - 1]
    /\ read' = [read EXCEPT ![s] = @ + 1]
    /\ recvWin' = [recvWin EXCEPT ![s] = @ + 1]
    /\ back' = back
         \o (IF Bug = "drop-stream-credit" THEN <<>> ELSE <<Msg("stream", s)>>)
         \o (IF CreditOnRead THEN <<Msg("conn", NoStream)>> ELSE <<>>)
    /\ UNCHANGED <<connWin, streamWin, toSend, ended, stopped, wire, cancelled,
                   resized, refused>>

\* RST_STREAM. Unread data is thrown away; its connection credit, if still
\* held, goes back now.
Cancel(s) ==
    /\ ~cancelled[s]
    /\ cancelled' = [cancelled EXCEPT ![s] = TRUE]
    /\ buf' = [buf EXCEPT ![s] = 0]
    /\ back' = Append(back, Msg("rst", s))
               \o [i \in 1..(IF CreditOnRead THEN buf[s] ELSE 0)
                       |-> Msg("conn", NoStream)]
    /\ UNCHANGED <<connWin, streamWin, toSend, ended, stopped, wire, recvWin,
                   read, resized, refused>>

\* SETTINGS_INITIAL_WINDOW_SIZE changes once, at any time.
SendSettings ==
    /\ resized = "no" /\ Resize # 0
    /\ back' = Append(back, Msg("settings", NoStream))
    /\ IF Bug = "resize-early"
         THEN ApplyResize /\ resized' = "applied"
         ELSE resized' = "sent" /\ UNCHANGED recvWin
    /\ UNCHANGED <<connWin, streamWin, toSend, ended, stopped, wire, buf, read,
                   cancelled, refused>>

----------------------------------------------------------------------------
Receive == ReceiveData \/ ReceiveEnd \/ ReceiveAck

Next == \/ \E s \in Streams : Send(s) \/ End(s) \/ Read(s) \/ Cancel(s)
        \/ ReceiveBack \/ Receive \/ SendSettings
        \/ UNCHANGED vars       \* a finished or stalled connection stays put

\* No fairness for Read(Slow): that reader may stall for ever. SF on
\* Send(Fast) is the scheduler's duty to serve every sendable stream.
Spec == /\ Init /\ [][Next]_vars
        /\ WF_vars(ReceiveBack) /\ WF_vars(Receive)
        /\ WF_vars(Read(Fast)) /\ SF_vars(Send(Fast))

----------------------------------------------------------------------------
(* Properties *)

Count(q, k, s) == Cardinality({i \in 1..Len(q) : q[i] = Msg(k, s)})

\* FLOW-1: connection credit is neither created nor lost, cancels included.
ConnCreditConserved ==
    connWin + Count(wire, "data", Slow) + Count(wire, "data", Fast)
      + Count(back, "conn", NoStream)
      + (IF CreditOnRead THEN buf[Slow] + buf[Fast] ELSE 0) = ConnInit

\* FLOW-2: the same for each live stream, across a SETTINGS change.
StreamCreditConserved ==
    \A s \in Streams : ~cancelled[s] =>
        streamWin[s] + Count(wire, "data", s) + buf[s] + Count(back, "stream", s)
          + Resize * Count(back, "settings", NoStream)
        = StreamInit + (IF resized = "no" THEN 0 ELSE Resize)

\* FLOW-3: unread data on a stream stays within the largest window advertised.
UnreadIsBounded == \A s \in Streams : buf[s] <= Largest

\* FLOW-4: a stalled reader cannot stop another stream.
FastFinishes == <>(read[Fast] = Units \/ cancelled[Fast])

\* FLOW-5: a sender that respects its windows is never refused.
NeverRefused == refused = {}
=============================================================================
