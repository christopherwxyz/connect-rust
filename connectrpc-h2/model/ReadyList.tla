------------------------------ MODULE ReadyList -----------------------------
(***************************************************************************)
(* How application tasks hand work to the connection task: a per-stream    *)
(* cell with a `queued` flag, one shared ready list, and an owner that     *)
(* swaps out the whole list and parks when it finds the list empty.        *)
(*                                                                         *)
(* Each action is one critical section. A cancel is a flag in the cell, so *)
(* it needs no queue slot and `Drop` never has to wait.                    *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Streams,
    MaxWork,       \* submissions per stream
    Bug            \* "none", or one of:
                   \*   "clear-late": take the work, unlock, clear `queued`
                   \*   "clear-early": clear `queued` on swap, before the work
                   \*   "arm-late": find the list empty, unlock, then arm

VARIABLES
    work, cancel, queued,      \* per-stream cell
    list, armed,               \* ready list and owner waker, one lock
    woken,                     \* a wake is on its way to the owner
    submitted, pushing,        \* application: submissions made; mid-push
    batch, owner, clearing,    \* owner: swapped-out streams and phase
    reset                      \* streams the owner has cancelled

vars == <<work, cancel, queued, list, armed, woken, submitted, pushing,
          batch, owner, clearing, reset>>

None == "none"
ASSUME None \notin Streams

TypeOK ==
    /\ work \in [Streams -> 0..MaxWork]
    /\ cancel \in [Streams -> BOOLEAN] /\ queued \in [Streams -> BOOLEAN]
    /\ list \in Seq(Streams) /\ batch \in Seq(Streams)
    /\ armed \in BOOLEAN /\ woken \in BOOLEAN
    /\ submitted \in [Streams -> 0..MaxWork]
    /\ pushing \subseteq Streams /\ reset \subseteq Streams
    /\ owner \in {"run", "arming", "parked"}
    /\ clearing \in Streams \cup {None}

Init ==
    /\ work = [s \in Streams |-> 0]
    /\ cancel = [s \in Streams |-> FALSE]
    /\ queued = [s \in Streams |-> FALSE]
    /\ list = <<>> /\ armed = FALSE /\ woken = FALSE
    /\ submitted = [s \in Streams |-> 0] /\ pushing = {}
    /\ batch = <<>> /\ owner = "run" /\ clearing = None /\ reset = {}

----------------------------------------------------------------------------
(* Application: one task per stream *)

\* Under the cell lock: record the change and claim the list entry if free.
Claim(s) ==
    IF queued[s]
      THEN UNCHANGED <<queued, pushing>>
      ELSE queued' = [queued EXCEPT ![s] = TRUE] /\ pushing' = pushing \cup {s}

Submit(s) ==
    /\ s \notin pushing /\ ~cancel[s] /\ submitted[s] < MaxWork
    /\ work' = [work EXCEPT ![s] = @ + 1]
    /\ submitted' = [submitted EXCEPT ![s] = @ + 1]
    /\ Claim(s)
    /\ UNCHANGED <<cancel, list, armed, woken, batch, owner, clearing, reset>>

Cancel(s) ==
    /\ s \notin pushing /\ ~cancel[s]
    /\ cancel' = [cancel EXCEPT ![s] = TRUE]
    /\ work' = [work EXCEPT ![s] = 0]          \* queued data is discarded
    /\ Claim(s)
    /\ UNCHANGED <<submitted, list, armed, woken, batch, owner, clearing, reset>>

\* Under the list lock: append, and take the owner's waker if it is armed.
Push(s) ==
    /\ s \in pushing
    /\ list' = Append(list, s) /\ pushing' = pushing \ {s}
    /\ woken' = (woken \/ armed) /\ armed' = FALSE
    /\ UNCHANGED <<work, cancel, queued, submitted, batch, owner, clearing, reset>>

----------------------------------------------------------------------------
(* Owner *)

Swap ==
    /\ owner = "run" /\ batch = <<>> /\ clearing = None /\ list # <<>>
    /\ batch' = list /\ list' = <<>>
    /\ queued' = IF Bug = "clear-early"
                   THEN [s \in Streams |-> FALSE] ELSE queued
    /\ UNCHANGED <<work, cancel, armed, woken, submitted, pushing,
                   owner, clearing, reset>>

\* Under the cell lock: take everything the stream has and free its entry.
Process ==
    /\ owner = "run" /\ batch # <<>> /\ clearing = None
    /\ LET s == Head(batch) IN
        /\ work' = [work EXCEPT ![s] = 0]
        /\ reset' = IF cancel[s] THEN reset \cup {s} ELSE reset
        /\ IF Bug = "clear-late"
             THEN clearing' = s /\ UNCHANGED queued
             ELSE queued' = [queued EXCEPT ![s] = FALSE] /\ UNCHANGED clearing
    /\ batch' = Tail(batch)
    /\ UNCHANGED <<cancel, list, armed, woken, submitted, pushing, owner>>

ClearQueuedLate ==
    /\ clearing # None
    /\ queued' = [queued EXCEPT ![clearing] = FALSE] /\ clearing' = None
    /\ UNCHANGED <<work, cancel, list, armed, woken, submitted, pushing,
                   batch, owner, reset>>

\* Under the list lock: empty means arm and park, in the same section.
Park ==
    /\ owner = "run" /\ batch = <<>> /\ clearing = None /\ list = <<>>
    /\ IF Bug = "arm-late"
         THEN owner' = "arming" /\ UNCHANGED armed
         ELSE owner' = "parked" /\ armed' = TRUE
    /\ UNCHANGED <<work, cancel, queued, list, woken, submitted, pushing,
                   batch, clearing, reset>>

FinishArming ==
    /\ owner = "arming"
    /\ owner' = "parked" /\ armed' = TRUE
    /\ UNCHANGED <<work, cancel, queued, list, woken, submitted, pushing,
                   batch, clearing, reset>>

Resume ==
    /\ owner = "parked" /\ woken
    /\ owner' = "run" /\ woken' = FALSE
    /\ UNCHANGED <<work, cancel, queued, list, armed, submitted, pushing,
                   batch, clearing, reset>>

----------------------------------------------------------------------------
OwnerStep == Swap \/ Process \/ ClearQueuedLate \/ Park \/ FinishArming \/ Resume
AppStep(s) == Submit(s) \/ Cancel(s) \/ Push(s)

\* An idle connection is allowed to stay idle; NoStrandedWork covers the rest.
Next == OwnerStep \/ (\E s \in Streams : AppStep(s)) \/ UNCHANGED vars

Spec == /\ Init /\ [][Next]_vars /\ WF_vars(OwnerStep)
        /\ \A s \in Streams : WF_vars(Push(s))

----------------------------------------------------------------------------
(* Properties *)

Occurrences(s) ==
    Cardinality({i \in 1..Len(list) : list[i] = s})
    + Cardinality({i \in 1..Len(batch) : batch[i] = s})
    + (IF s \in pushing THEN 1 ELSE 0)

\* READY-1: one entry per stream, so the list is bounded by live streams.
AtMostOneEntry == \A s \in Streams : Occurrences(s) <= 1

\* READY-2: the owner never sleeps while a stream needs it.
NoStrandedWork ==
    owner = "parked" /\ ~woken /\ pushing = {} =>
        \A s \in Streams : work[s] = 0 /\ (cancel[s] => s \in reset)

\* READY-3: submitted work is taken, and every cancel is acted on.
WorkIsTaken == \A s \in Streams : work[s] > 0 ~> work[s] = 0
CancelIsActedOn == \A s \in Streams : cancel[s] ~> s \in reset
=============================================================================
