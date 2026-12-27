------------------------------ MODULE RecvCell ------------------------------
(***************************************************************************)
(* The receive half of one stream, shared by the connection task (owner)   *)
(* and one application task.                                               *)
(*                                                                         *)
(* Rule being checked: queued events, terminal state and waker sit behind  *)
(* ONE lock, and each operation is ONE critical section. Every action      *)
(* below is one critical section.                                          *)
(*                                                                         *)
(* `Bug` breaks that rule on purpose, the way h2 PR #917 does. TLC must    *)
(* reject each broken variant; see check.sh.                               *)
(***************************************************************************)
EXTENDS Naturals, Sequences

CONSTANTS
    NData,           \* DATA events the peer sends before its trailers
    Bug              \* "none", or one of:
                     \*   "split-terminal": end the stream, then queue trailers
                     \*   "split-park": find nothing, unlock, store the waker

VARIABLES
    queue, terminal, waker,        \* the cell, guarded by one lock
    woken,                         \* a wake is on its way to the application
    sent, owner,                   \* owner: DATA delivered so far, and phase
    app, got, result               \* application: phase, events seen, outcome

vars == <<queue, terminal, waker, woken, sent, owner, app, got, result>>

TypeOK ==
    /\ queue \in Seq({"data", "trailers"})
    /\ terminal \in {"none", "eos", "reset"}
    /\ waker \in BOOLEAN /\ woken \in BOOLEAN
    /\ sent \in 0..NData
    /\ owner \in {"open", "half", "closed"}
    /\ app \in {"run", "parking", "parked", "done", "dropped"}
    /\ got \in Seq({"data", "trailers"})
    /\ result \in {"none", "eos", "reset"}

Init ==
    /\ queue = <<>> /\ terminal = "none" /\ waker = FALSE /\ woken = FALSE
    /\ sent = 0 /\ owner = "open"
    /\ app = "run" /\ got = <<>> /\ result = "none"

\* Take the waker, if one is stored, and fire it.
Wake == /\ woken' = (woken \/ waker)
        /\ waker' = FALSE

----------------------------------------------------------------------------
(* Owner *)

PublishData ==
    /\ owner = "open" /\ sent < NData
    /\ queue' = Append(queue, "data") /\ sent' = sent + 1
    /\ Wake
    /\ UNCHANGED <<terminal, owner, app, got, result>>

PublishEnd ==
    /\ Bug # "split-terminal"
    /\ owner = "open" /\ sent = NData
    /\ queue' = Append(queue, "trailers") /\ terminal' = "eos"
    /\ owner' = "closed"
    /\ Wake
    /\ UNCHANGED <<sent, app, got, result>>

PublishEndFirstHalf ==
    /\ Bug = "split-terminal"
    /\ owner = "open" /\ sent = NData
    /\ terminal' = "eos" /\ owner' = "half"
    /\ UNCHANGED <<queue, waker, woken, sent, app, got, result>>

PublishEndSecondHalf ==
    /\ owner = "half"
    /\ queue' = Append(queue, "trailers") /\ owner' = "closed"
    /\ Wake
    /\ UNCHANGED <<terminal, sent, app, got, result>>

\* RST_STREAM, GOAWAY or connection failure, at any point before the end.
\* Events already queued stay readable.
PublishReset ==
    /\ owner = "open"
    /\ terminal' = "reset" /\ owner' = "closed"
    /\ Wake
    /\ UNCHANGED <<queue, sent, app, got, result>>

----------------------------------------------------------------------------
(* Application *)

PollReady ==
    /\ app = "run"
    /\ \/ /\ queue # <<>>
          /\ got' = Append(got, Head(queue)) /\ queue' = Tail(queue)
          /\ UNCHANGED <<app, result>>
       \/ /\ queue = <<>> /\ terminal # "none"
          /\ app' = "done" /\ result' = terminal
          /\ UNCHANGED <<queue, got>>
    /\ UNCHANGED <<terminal, waker, woken, sent, owner>>

PollPending ==
    /\ app = "run" /\ queue = <<>> /\ terminal = "none"
    /\ IF Bug = "split-park"
         THEN app' = "parking" /\ UNCHANGED waker
         ELSE app' = "parked" /\ waker' = TRUE
    /\ UNCHANGED <<queue, terminal, woken, sent, owner, got, result>>

StoreWakerLate ==
    /\ app = "parking"
    /\ app' = "parked" /\ waker' = TRUE
    /\ UNCHANGED <<queue, terminal, woken, sent, owner, got, result>>

Resume ==
    /\ app = "parked" /\ woken
    /\ app' = "run" /\ woken' = FALSE
    /\ UNCHANGED <<queue, terminal, waker, sent, owner, got, result>>

DropHandle ==
    /\ app \in {"run", "parked"}
    /\ app' = "dropped" /\ waker' = FALSE
    /\ UNCHANGED <<queue, terminal, woken, sent, owner, got, result>>

----------------------------------------------------------------------------
OwnerStep == \/ PublishData \/ PublishEnd \/ PublishEndFirstHalf
             \/ PublishEndSecondHalf \/ PublishReset
AppStep == PollReady \/ PollPending \/ StoreWakerLate \/ Resume

\* Reaching a final phase is the expected end, not a deadlock.
Finished == app \in {"done", "dropped"} /\ owner = "closed" /\ UNCHANGED vars

Next == OwnerStep \/ AppStep \/ DropHandle \/ Finished

Spec == Init /\ [][Next]_vars /\ WF_vars(OwnerStep) /\ WF_vars(AppStep)

----------------------------------------------------------------------------
(* Properties *)

\* CELL-1: a clean end is only reported after every event, trailers included.
CleanEndIsComplete ==
    result = "eos" =>
        /\ Len(got) = NData + 1
        /\ got[NData + 1] = "trailers"
        /\ \A i \in 1..NData : got[i] = "data"

\* CELL-2: an application never sleeps on something it could consume.
NoLostWakeup ==
    app = "parked" /\ (queue # <<>> \/ terminal # "none") => woken

\* CELL-3: every live reader reaches an outcome.
ReaderFinishes == <>(app \in {"done", "dropped"})
=============================================================================
