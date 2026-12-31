---------------------------- MODULE RedundantCan ----------------------------
(***************************************************************************)
(* How redundant CAN merges its buses: one sender, 2 or 3 buses and one    *)
(* receiver. The rules are those of CopySender, CopyMatcher and CopyWindow *)
(* (crates/protocol/ww_link/src/can/redundant.rs) and of RedundantTx and RedundantRx       *)
(* (crates/device/ww_device/src/can/redundant.rs). README.md says what is left out.      *)
(*                                                                         *)
(* A tick is the time of the shortest frame. A bus sends at most one frame *)
(* in a tick. In a tick the buses and the sender take their steps in any   *)
(* order, and then the receiver takes its own. The sender and the receiver *)
(* share nothing, so this leaves out no case as long as the receiver may   *)
(* find a frame of this tick or not: it may have looked before that came.  *)
(* An interrupt puts the frames into the receive queues, up to a tick late *)
(* and for all buses at once.                                              *)
(***************************************************************************)
EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS
  Buses,          \* how many buses, 2 or 3
  Scripts,        \* what the sender may send: sequences of <<priority, message>>, one for each frame
  Counts,         \* COUNTS: the transfer count wraps after this many frames of a priority
  Frames,         \* FRAMES: how many frames the receiver knows
  QueueLen,       \* room in the transmit queue of a bus
  StuckWindows,   \* STUCK_WINDOWS
  BusyWindows,    \* BUSY_WINDOWS
  RetryWindows,   \* RETRY_WINDOWS
  SendTimeout,    \* ticks after which a send gives up
  ReadLag,        \* ticks a received frame waits at most until the receiver takes it
  Good,           \* the bus that works all the time, 0 for none
  MaxDelay,       \* ticks that buses with waiting frames send nothing in, as other nodes keep them busy, all in all
  MaxOff,         \* how many times a bus goes bus-off
  MaxBreaks,      \* how many times a bus breaks, so that nobody acknowledges
  MaxMissed,      \* how many frames the receiver alone misses on a bus
  MaxTwice,       \* how many frames a bus brings although its sender saw an error: it sends them again
  BlockAt,        \* the tick at which the one block of a schedule begins, which only the receiver knows
  BlockLen,       \* its ticks, 0 for no block
  LookAgain,      \* 82d5d65a2: look again before a frame after a gap passes
  OlderFirst,     \* eb4976844: the older frame of two buses first
  ByClock,        \* b1beac630: that order goes by the clock, not by the time without the blocks
  CountAtOff,     \* 016d8d9e7: count what a bus sent right before it left
  OldestOfAll,    \* afc76e871: an older frame after a gap goes before one that follows its priority, too
  LookAlways,     \* afc76e871: look again before a frame that follows its priority passes, too
  Stops,          \* how many stops the sender sends, each at any time
  SlotAt,         \* when its slots are, in ticks after BlockAt: <<>> for a sender that doesn't know the schedule
  AgesByRank,     \* 6a90e06bab: what is late or far ahead goes by the frames of the same rank
  UrgentFirst,    \* 3e56cdac3a: a stop or a slot passes the ordinary frames of the other buses
  SlotWaits,      \* 078c3b66dc: a prepared slot doesn't pass what waits behind the first stop
  DropsSlots,     \* a slot that still waits at the end of the block is dropped (Hold::close)
  StopsWaitAlone, \* each stop has a time of its own after which a bus gives it up (Kept::give_up)
  ShowsEachRank   \* a bus shows its first frame of each rank: when it shows one alone, that hides older ones of other ranks

ASSUME Buses \in 2..8 /\ Good \in 0..Buses
\* a sixth is the least that leaves room for a look and a cancelled frame on the wire
ASSUME Counts >= 6 /\ Counts % 2 = 0
ASSUME \A k \in DOMAIN SlotAt : SlotAt[k] < BlockLen

VARIABLES
  now,
  \* the sender
  script, newest, tx, cur, lookSet, mustLook,
  \* the transmit half of the driver of each bus, with the bus itself
  drv,
  \* the receiver: driver queues, RedundantRx, CopyMatcher
  rxq, slot, turn, pc, ring, lastCame, readTo,
  \* the block of the schedule: when it began, -1 before that
  block,
  \* the stops that were sent so far
  stopped,
  \* what happened: delivered frames, faults left, the documented limits
  out, left, missed, strays, excused, overloaded,
  \* whose turn it is in this tick: "buses", with the sender, or "receiver"
  phase,
  \* an interrupt ran in this tick: it brought every frame of the ticks before to the queues, on all buses
  brought

senderVars == <<script, newest, tx, cur, lookSet, mustLook>>
rxVars     == <<slot, turn, pc, ring, lastCame, readTo, out>>
limitVars  == <<missed, strays, excused>>
vars == <<now, senderVars, drv, rxq, rxVars, block, stopped, left, limitVars, overloaded, phase, brought>>

Bus == 1..Buses
\* CopyWindow: half of the counts less one, in frames. The receiver knows a frame for two of them.
Behind == Counts \div 2 - 1
Window == Behind
Known  == 2 * Window

Max(a, b) == IF a > b THEN a ELSE b
Min(a, b) == IF a < b THEN a ELSE b
MinOf(S)  == CHOOSE x \in S : \A y \in S : x <= y
Range(s)  == {s[i] : i \in DOMAIN s}

\* A frame is a number: first those of the script, then the stops, then the slots. The higher priority of the two is 7, as
\* on the bus. CopyFrame::rank has 0 for a stop, 1 for a slot and 2 for all others.
StopNo(k) == Len(script) + k
SlotNo(k) == Len(script) + Stops + k
HasUrgent == Stops > 0 \/ SlotAt # <<>>
Rank(n)   == IF n <= Len(script) THEN 2 ELSE IF n <= Len(script) + Stops THEN 0 ELSE 1
Prio(n)   == IF Rank(n) = 2 THEN script[n][1] ELSE 7 - Rank(n)
Msg(n)    == IF Rank(n) = 2 THEN script[n][2] ELSE -n
\* the transfer count in the identifier of frame n
CountsOf ==
  TLCEval([s \in Scripts |-> [n \in DOMAIN s |-> Cardinality({m \in 1..n-1 : s[m][1] = s[n][1]}) % Counts]])
Count(n) == CASE Rank(n) = 2 -> CountsOf[script][n]
              [] Rank(n) = 0 -> (n - StopNo(1)) % Counts
              [] OTHER       -> (n - SlotNo(1)) % Counts
SameKey(m, n) == Prio(m) = Prio(n) /\ Count(m) = Count(n)
\* Key::behind: frames of the stream from m to `later`
BehindOf(m, later) == (Count(later) - Count(m) + Counts) % Counts

\* The time `t` without the block (Slots::free)
Free(t) ==
  IF BlockLen = 0 \/ block < 0 \/ t <= block THEN t
  ELSE IF t < block + BlockLen THEN block ELSE t - BlockLen

\* A sender with slots holds its ordinary frames in the block, and goes by the time without it
Held == SlotAt # <<>> /\ block >= 0 /\ now < block + BlockLen
SenderNow == IF SlotAt = <<>> THEN now ELSE Free(now)

----------------------------------------------------------------------------
(* The sender: TxBus and CopySender. `d` is the driver of a bus, `b` the TxBus. *)

\* Hold::waiting: without the stops that wait, and without slots
Waiting(d) == Len(d.q) + (IF d.ghost = 0 \/ Rank(d.ghost) = 1 THEN 0 ELSE 1)

Leave(b, last) == [b EXCEPT !.part = "Out", !.lacks = last, !.outSince = SenderNow]

\* TxBus::sample. One sample for each quarter of a window.
Sample(passed, sent, before) ==
  IF passed # <<>> /\ (before - passed[Len(passed)].at) * 4 < Window
  THEN [passed EXCEPT ![Len(passed)].number = sent]
  ELSE Append(passed, [number |-> sent, at |-> before])

\* TxBus::count_sent
CountSent(b, unsent) ==
  LET sent == b.last - unsent IN
  IF sent > b.sent
  THEN [b EXCEPT !.sent = sent, !.moved = SenderNow, !.passed = Sample(b.passed, sent, b.looked)]
  ELSE b

\* TxBus::left
Left(b, d) ==
  IF b.part = "Out" THEN b
  ELSE LET counts == CountAtOff /\ d.unsent >= 0 /\ d.offs = 1
       IN  Leave(IF counts THEN CountSent(b, d.unsent) ELSE b, newest)

RECURSIVE Expire(_)
Expire(b) ==
  IF b.passed # <<>> /\ SenderNow - b.passed[1].at >= Window
  THEN Expire([b EXCEPT !.due = b.passed[1].number, !.passed = Tail(b.passed)])
  ELSE b

\* CopySender::follow
Follow(b, d) ==
  LET b1 == IF d.offs > 0 \/ ~d.on THEN Left(b, d) ELSE b
      b2 == IF b1.part = "Out" THEN b1 ELSE CountSent(b1, Waiting(d))
      b3 == [b2 EXCEPT !.looked = SenderNow, !.moved = IF Waiting(d) = 0 THEN SenderNow ELSE @]
  IN  Expire(b3)

\* The frame that may be on the wire, 0 for none: that of an attempt that a stop or the hold cancelled (`lock`), or the
\* first one in the order of the driver
OnWire(d) ==
  IF ~d.on THEN 0
  ELSE IF d.lock # 0 THEN d.lock
  ELSE IF d.stops # <<>> THEN d.stops[1]
  ELSE IF d.slots # <<>> THEN d.slots[1]
  ELSE IF d.q # <<>> /\ ~Held THEN d.q[1] ELSE 0

\* The driver gave up some frames. The one on the wire ends its attempt, `ticks` from now at the latest.
EndAttempt(before, d, ticks) ==
  LET n == OnWire(before)
      isGone == n # 0 /\ n \notin Range(d.stops) \cup Range(d.slots) \cup Range(d.q)
  IN  IF ~isGone THEN d
      ELSE IF d.ghost # 0 THEN [d EXCEPT !.lock = 0]
      ELSE [d EXCEPT !.lock = 0, !.ghost = n, !.ghostLeft = ticks]

\* The driver cancels all but the newest `keep`. The first one may be on the wire: that attempt ends by itself.
\* Stops stay (Hold::drop_waiting), and slots do unless all frames go (Hold::drop_all_but).
Cancel(d, keep) ==
  LET kept == Min(keep, Len(d.q))
      gone == Len(d.q) - kept
  IN  EndAttempt(d, [d EXCEPT !.q = SubSeq(d.q, gone + 1, Len(d.q)), !.slots = IF keep = 0 THEN <<>> ELSE @], 2)

\* Hold::limit_stops: another bus delivered the stops up to `delivered`, 0 for none. `giveUp` has the times after which this bus
\* drops the stops up to `last`. Without `StopsWaitAlone` it has one time only, and a later stop gets one when that is over.
LimitStops(d, delivered) ==
  IF d.stops = <<>> THEN [d EXCEPT !.elsewhere = 0, !.giveUp = <<>>]
  ELSE
    LET last == IF delivered # 0 THEN delivered ELSE d.elsewhere
        waits == d.giveUp
        isNew == IF waits = <<>> THEN d.stops[1] <= last ELSE StopsWaitAlone /\ last > waits[Len(waits)].last
        due  == IF isNew THEN Append(waits, [last |-> last, at |-> now + Window]) ELSE waits
        d1   == [d EXCEPT !.elsewhere = last, !.giveUp = due]
        over == {0} \cup {w.last : w \in {w \in Range(due) : now >= w.at}}
        drops == CHOOSE n \in over : \A o \in over : n >= o
    IN  IF drops = 0 THEN d1
        ELSE EndAttempt(d1, [d1 EXCEPT !.giveUp = SelectSeq(@, LAMBDA w : w.last > drops),
                                       !.stops = SelectSeq(@, LAMBDA n : n > drops)], 2)

\* The last stop that a bus but `i` delivered
DeliveredBeside(drivers, i) ==
  LET all == {0} \cup {drivers[o].delivered : o \in Bus \ {i}} IN CHOOSE n \in all : \A o \in all : n >= o

\* RedundantCan::limit_stops
LimitAll(drivers) ==
  IF Stops = 0 THEN drivers ELSE TLCEval([i \in Bus |-> LimitStops(drivers[i], DeliveredBeside(drivers, i))])

\* CopySender::take_stuck for the buses from `i` on. `s` has the sender, the drivers and whether a limit was reached.
RECURSIVE TakeStuck(_, _)
TakeStuck(s, i) ==
  IF i > Buses THEN s ELSE
  LET b == s.tx[i]
      by == {o \in Bus \ {i} : s.tx[o].due > b.sent}
  IN
  IF Waiting(s.drv[i]) = 0 \/ b.part = "Out" \/ by = {} THEN TakeStuck(s, i + 1)
  ELSE
    LET due == CHOOSE n \in {s.tx[o].due : o \in by} : \A o \in by : n >= s.tx[o].due
        hasRest == \E o \in by : s.tx[o].part = "Full"
        s1 == IF hasRest \/ due >= b.last
              THEN [s EXCEPT !.tx[i] = Leave(b, newest), !.drv[i] = Cancel(@, 0)]
              ELSE [s EXCEPT !.tx[i].sent = due, !.drv[i] = Cancel(@, b.last - due)]
    IN  TakeStuck([s1 EXCEPT !.over = @ \/ i = Good], i + 1)

\* RedundantCan::look
Look ==
  LET followed == [tx  |-> TLCEval([i \in Bus |-> Follow(tx[i], drv[i])]),
                   drv |-> TLCEval([i \in Bus |-> [drv[i] EXCEPT !.offs = 0]]),
                   over |-> overloaded]
      taken == TLCEval(TakeStuck(TLCEval(followed), 1))
  IN  [taken EXCEPT !.drv = LimitAll(taken.drv)]

\* CopySender::offer_missed: another bus has sent all that bus `i` lacks, or nothing for long
HasSent(s, i, o) ==
  Waiting(s.state[o]) = 0 \/ s.tx[o].sent >= s.tx[i].lacks
GaveUpOn(s, o) ==
  SenderNow - s.tx[o].moved >= Window * (IF drv[o].broken THEN StuckWindows ELSE BusyWindows)

Offer(s, i) ==
  LET b == s.tx[i]
      orSkip == IF s.cur.taken THEN "Skip" ELSE "Wait"
      others == Bus \ {i}
  IN
  IF b.part = "Full" THEN "Queue"
  ELSE IF ~s.state[i].on \/ Waiting(s.state[i]) > 0 THEN orSkip
  ELSE IF \A o \in others : HasSent(s, i, o) \/ GaveUpOn(s, o) THEN "Queue"
  ELSE IF b.part = "Trial" \/ SenderNow - b.outSince >= Window * RetryWindows THEN "Wait"
  ELSE orSkip

\* CopySender::queued
Queued(b, n) ==
  LET part == IF b.part \in {"Out", "Behind"} THEN "Trial" ELSE "Full"
  IN  [b EXCEPT !.part = part, !.last = n, !.sent = IF part = "Trial" THEN n - 1 ELSE @]

\* RedundantCan::offer_all: twice over the buses that are still open
RECURSIVE OfferAll(_, _)
OfferAll(s, k) ==
  IF k > 2 * Buses \/ s.cur.open = {} THEN s ELSE
  LET i == ((k - 1) % Buses) + 1
      n == s.cur.n
      offer == Offer(s, i)
      \* Hold::try_send: not in the block, nor while an attempt that a stop cancelled goes on
      hasRoom == /\ s.drv[i].on /\ ~Held /\ s.drv[i].lock = 0
                 /\ Waiting(s.drv[i]) + Len(s.drv[i].stops) + Len(s.drv[i].slots) < QueueLen
      overtakes == s.tx[i].part # "Full" /\ Good \notin {0, i} /\ ~HasSent(s, i, Good)
  IN
  IF i \notin s.cur.open THEN OfferAll(s, k + 1)
  ELSE IF offer = "Skip" THEN
    OfferAll([s EXCEPT !.tx[i].lacks = n, !.cur.open = @ \ {i}], k + 1)
  ELSE IF offer = "Queue" /\ hasRoom THEN
    OfferAll([s EXCEPT !.tx[i] = Queued(@, n),
                       !.drv[i].q = Append(@, n), !.drv[i].unsent = -1,
                       !.cur.open = @ \ {i}, !.cur.taken = TRUE,
                       !.over = @ \/ overtakes], k + 1)
  ELSE OfferAll(s, k + 1)

NoSend == [n |-> 0, start |-> 0, open |-> {}, taken |-> FALSE]

\* The end of a try: the frame is decided on every bus, or the send timeout is over (RedundantCan::send)
EndTry(s) ==
  LET isOver == SenderNow - s.cur.start >= SendTimeout
  IN  IF s.cur.open = {} \/ (isOver /\ s.cur.taken) THEN [s EXCEPT !.cur = NoSend]
      ELSE IF isOver THEN
        [s EXCEPT !.cur = NoSend,
                  !.tx = [i \in Bus |-> Leave(s.tx[i], s.newest)],
                  !.drv = [i \in Bus |-> Cancel(s.drv[i], 0)]]
      ELSE s

AfterLook(looked, sending, last) ==
  [tx |-> looked.tx, drv |-> looked.drv, over |-> looked.over, state |-> looked.drv, cur |-> sending,
   newest |-> last]

\* What the good bus gave up: a slot, or a stop that another bus sent, but that the receiver missed there
GoodGaveUp(before, after) ==
  {n \in Range(before.slots) : n \notin Range(after.slots)}
  \cup {n \in Range(before.stops) : n \notin Range(after.stops) /\ \E i \in Bus : n \in missed[i]}

Put(s) ==
  /\ tx' = s.tx
  /\ drv' = s.drv
  /\ cur' = s.cur
  /\ newest' = s.newest
  /\ overloaded' = s.over
  /\ excused' = IF Good = 0 THEN excused ELSE excused \cup GoodGaveUp(drv[Good], s.drv[Good])
  \* a frame waits, or did when this look began
  /\ lookSet' = \E i \in Bus : Waiting(drv[i]) > 0 \/ Waiting(s.drv[i]) > 0 \/ s.drv[i].stops # <<>>
  /\ mustLook' = FALSE

\* The task that sends or takes frames back looks at the queues
SenderLooks ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ mustLook
  /\ LET s == AfterLook(Look, cur, newest)
     IN  Put(IF cur.n = 0 THEN s ELSE EndTry(OfferAll(s, 1)))
  /\ UNCHANGED <<now, script, rxq, rxVars, block, stopped, left, missed, strays>>

\* The next frame: a look, CopySender::begin, and a try on each bus
SenderBegins ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ cur.n = 0
  /\ newest < Len(script)
  /\ LET n == newest + 1
         looked == Look
         Begin(b) == IF b.last = newest THEN b
                     ELSE IF b.part = "Full"
                     THEN [b EXCEPT !.part = "Behind", !.lacks = newest, !.outSince = SenderNow]
                     ELSE [b EXCEPT !.lacks = newest]
         begun == [looked EXCEPT !.tx = TLCEval([i \in Bus |-> Begin(looked.tx[i])])]
         sending == [n |-> n, start |-> SenderNow, open |-> Bus, taken |-> FALSE]
     IN  Put(EndTry(OfferAll(AfterLook(begun, sending, n), 1)))
  /\ UNCHANGED <<now, script, rxq, rxVars, block, stopped, left, missed, strays>>

\* RedundantCan::send_stop, from an interrupt at any time: on every bus, whatever is known of it. An attempt of another
\* frame may be on the wire. When it fails, the frame goes back behind the stop, else it was before it.
SenderStops ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ stopped < Stops
  /\ stopped' = stopped + 1
  /\ LET limited == LimitAll(drv)
         Attempts(d) == IF d.wire /\ d.ghost = 0 /\ d.stops = <<>> /\ OnWire(d) # 0 THEN {0, OnWire(d)} ELSE {d.lock}
     IN  /\ \E locks \in [Bus -> UNION {Attempts(limited[i]) : i \in Bus}] :
              /\ \A i \in Bus : locks[i] \in Attempts(limited[i])
              /\ drv' = [i \in Bus |-> [limited[i] EXCEPT !.stops = Append(@, StopNo(stopped + 1)), !.delivered = 0,
                                                            !.lock = locks[i]]]
         /\ excused' = IF Good = 0 THEN excused ELSE excused \cup GoodGaveUp(drv[Good], limited[Good])
  /\ lookSet' = TRUE
  /\ mustLook' = (mustLook \/ cur.n # 0)
  /\ UNCHANGED <<now, script, newest, tx, cur, rxq, rxVars, block, left, missed, strays, overloaded>>

----------------------------------------------------------------------------
(* The buses *)

\* A change of a driver wakes a send that waits
Wake == mustLook' = (mustLook \/ cur.n # 0)

Empty == [n |-> 0, at |-> 0]

\* The order of Hold::go_on: a stop, then a slot, then the ordinary frames unless the block holds them
First(d) == IF d.ghost # 0 THEN d.ghost ELSE OnWire(d)
Without(q, n) == IF q # <<>> /\ q[1] = n THEN Tail(q) ELSE q

\* The receiver has frame n, or could have read it before this tick
CameBefore(n) ==
  \/ n \in Range(out)
  \/ \E b \in Bus : \E f \in Range(slot[b]) \cup Range(rxq[b]) : f.n = n /\ f.at < now

\* Frame n came to the receiver on bus i. A frame that the receiver alone missed there comes behind it on another bus:
\* too late when both have one priority, else out of its place. The value of an earlier slot is too late as well when it ends in
\* the same tick on another bus, or still waits there behind a stop: no older value is passed on after a newer one.
Arrives(n, i) ==
  /\ rxq' = [rxq EXCEPT ![i] = Append(@, [n |-> n, at |-> now])]
  /\ LET late == {m \in missed[i] : m < n /\ (Rank(n) = 2 \/ Prio(m) = Prio(n)) /\ ~CameBefore(m)}
     IN  /\ strays' = strays \cup late
         /\ excused' = excused \cup {m \in late : Prio(m) = Prio(n)}
                               \cup {m \in SlotNo(1)..(n - 1) : Rank(n) = 1 /\ ~CameBefore(m) /\ m \notin Range(drv[i].slots)}
  /\ UNCHANGED missed

Sends(i) ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ drv[i].wire
  /\ LET d == drv[i]
         n == First(d)
         sent == IF d.ghost # 0 THEN [d EXCEPT !.ghost = 0, !.ghostLeft = 0, !.wire = FALSE]
                 ELSE [d EXCEPT !.q = Without(d.q, n), !.slots = Without(d.slots, n), !.stops = Without(d.stops, n),
                                !.lock = 0, !.wire = FALSE, !.delivered = IF Rank(n) = 0 THEN n ELSE @]
     IN
     \/ /\ drv' = [drv EXCEPT ![i] = sent]
        /\ Arrives(n, i)
        /\ UNCHANGED left
     \* another node acknowledged it, and the receiver missed it
     \/ /\ i # Good /\ left.missed > 0
        /\ drv' = [drv EXCEPT ![i] = sent]
        /\ missed' = [missed EXCEPT ![i] = @ \cup {n}]
        /\ left' = [left EXCEPT !.missed = @ - 1]
        /\ UNCHANGED <<rxq, strays, excused>>
     \* an error in the last bit: the receiver has it, and the sender repeats it unless it was cancelled
     \/ /\ i # Good /\ left.twice > 0
        /\ drv' = [drv EXCEPT ![i] = IF d.ghost # 0 THEN sent ELSE [d EXCEPT !.lock = 0, !.wire = FALSE]]
        /\ Arrives(n, i)
        /\ left' = [left EXCEPT !.twice = @ - 1]
  /\ Wake
  /\ UNCHANGED <<now, script, newest, tx, cur, lookSet, rxVars, block, stopped, overloaded>>

\* Bus-off: the driver drops what waits but the stops, and notes how many frames that were
GoesOff(i) ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ i # Good /\ left.off > 0 /\ drv[i].on
  /\ drv' = [drv EXCEPT ![i] = [@ EXCEPT !.q = <<>>, !.slots = <<>>, !.lock = 0, !.ghost = 0, !.ghostLeft = 0, !.wire = FALSE,
                                         !.on = FALSE, !.offs = Min(@ + 1, 2), !.unsent = Waiting(drv[i])]]
  /\ left' = [left EXCEPT !.off = @ - 1]
  /\ Wake
  /\ UNCHANGED <<now, script, newest, tx, cur, lookSet, rxq, rxVars, block, stopped, limitVars, overloaded>>

\* Nobody acknowledges any more
Breaks(i) ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ i # Good /\ left.breaks > 0 /\ ~drv[i].broken
  /\ drv' = [drv EXCEPT ![i].broken = TRUE, ![i].wire = FALSE]
  /\ left' = [left EXCEPT !.breaks = @ - 1]
  /\ Wake
  /\ UNCHANGED <<now, script, newest, tx, cur, lookSet, rxq, rxVars, block, stopped, limitVars, overloaded>>

WorksAgain(i) ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ ~drv[i].on \/ drv[i].broken
  /\ drv' = [drv EXCEPT ![i].on = TRUE, ![i].broken = FALSE]
  /\ Wake
  /\ UNCHANGED <<now, script, newest, tx, cur, lookSet, rxq, rxVars, block, stopped, left, limitVars, overloaded>>

----------------------------------------------------------------------------
(* The receiver: CopyMatcher *)

IsStale(t) == Free(t) - lastCame > Known
Age(i, t) == Free(t) - Free(ring[i].at)

\* CopyMatcher::read_before. Frames of a higher rank come after those of a lower one.
AgeRank(n) == IF AgesByRank THEN Rank(n) ELSE 2
ReadBefore(to, rank) == LET all == {to[r] : r \in rank..2} IN CHOOSE t \in all : \A u \in all : t >= u

\* CopyMatcher::find, from the newest frame to the oldest. The answer is a kind, and the place of a copy.
RECURSIVE Scan(_, _, _, _, _)
Scan(f, b, i, newestAt, isPassed) ==
  IF i = 0 THEN [kind |-> "None", newestAt |-> newestAt, here |-> 0, isPassed |-> isPassed]
  ELSE IF Prio(ring[i].n) # Prio(f.n) \/ Age(i, f.at) > Known THEN Scan(f, b, i - 1, newestAt, isPassed)
  ELSE
    LET isHere == b \in ring[i].buses
        isSame == SameKey(ring[i].n, f.n)
        isAfter == Free(f.at) < lastCame /\ Age(i, f.at) < -Known
        newestNow == IF newestAt = 0 THEN i ELSE newestAt
        passedNow == IF isSame THEN isAfter ELSE isPassed
    IN
    IF isSame /\ ~isAfter THEN [kind |-> IF isHere THEN "Repeat" ELSE "Copy", at |-> i]
    ELSE IF isHere THEN [kind |-> "None", newestAt |-> newestNow, here |-> i, isPassed |-> passedNow]
    ELSE Scan(f, b, i - 1, newestNow, passedNow)

IsTooEarly(behind, i, t) ==
  Age(i, t) < 0 \/ Age(i, t) * Behind < (Counts - behind) * Window

Find(f, b) ==
  LET seen == Scan(f, b, IF IsStale(f.at) THEN 0 ELSE Len(ring), 0, FALSE)
      last == ring[seen.newestAt].n
      isFromBefore == Free(f.at) < lastCame /\ Age(seen.newestAt, f.at) < -Window
      isLate ==
        \/ isFromBefore
        \/ IF seen.here # 0
           THEN BehindOf(ring[seen.here].n, f.n) < BehindOf(ring[seen.here].n, last)
           ELSE LET behind == BehindOf(f.n, last)
                IN  behind < Counts \div 2 /\ IsTooEarly(behind, seen.newestAt, f.at)
  IN
  IF seen.kind # "None" THEN seen
  ELSE IF seen.isPassed \/ readTo[AgeRank(f.n)] - Free(f.at) > Known THEN [kind |-> "Late"]
  ELSE IF seen.newestAt = 0 THEN [kind |-> "First", gap |-> TRUE]
  ELSE IF isLate THEN [kind |-> "Late"]
  ELSE [kind |-> "First", gap |-> BehindOf(last, f.n) # 1]

----------------------------------------------------------------------------
(* The receiver: RedundantRx. slot[b] has the frames that bus b shows and that were not taken yet, in the order in which  *)
(* they were read.                                                                                                     *)

Shown == UNION {Range(slot[b]) : b \in Bus}
\* Fronts::first: the first frame of `rank` that each bus shows, or n = 0
Row(sl, rank) ==
  [b \in Bus |-> LET each == {k \in DOMAIN sl[b] : Rank(sl[b][k].n) = rank} IN IF each = {} THEN Empty ELSE sl[b][MinOf(each)]]
Filled(row) == {b \in Bus : row[b].n # 0}
OldestIn(row, rank) == MinOf({Free(row[b].at) : b \in {b \in Filled(row) : AgeRank(row[b].n) = rank}})
\* The time that no frame of `rank` is older than that may still wait, when `f` is taken. Fronts::oldest: a bus without one of
\* that rank counts with the oldest frame that it shows. Without `ShowsEachRank`, any frame may wait behind one of a lower rank.
OldestBeside(sl, f) ==
  LET rank == Rank(f.n)
      At(b) ==
        IF ShowsEachRank
        THEN LET first == Row(sl, rank)[b] IN
             IF first.n # 0 THEN Free(first.at) ELSE MinOf({Free(g.at) : g \in Range(sl[b])})
        ELSE IF Rank(sl[b][1].n) < rank THEN 0 ELSE Free(sl[b][1].at)
  IN  MinOf({Free(f.at)} \cup {At(b) : b \in {b \in Bus : sl[b] # <<>>}})

\* The frame `f` came to its controller in this tick or in the last one: an interrupt brings it
IsNew(f) == f.at >= now - 1
\* How many frames of the queue `q` the receiver may find. `has` tells whether the interrupt ran in this tick.
Seen(q, has) ==
  {Cardinality({k \in DOMAIN q : q[k].at < now - 1 \/ (has /\ q[k].at = now - 1)}),
   Cardinality({k \in DOMAIN q : q[k].at < now}), Len(q)}
\* The place of the frame that the queue hands out next, of the first `count` frames in it: the lowest rank first
NextIn(q, count) ==
  CHOOSE k \in 1..count : \A j \in 1..count : Rank(q[k].n) < Rank(q[j].n) \/ (Rank(q[k].n) = Rank(q[j].n) /\ k <= j)
IsUrgent(q, count) == HasUrgent /\ \E k \in 1..count : Rank(q[k].n) < 2
RemoveAt(q, k) == SubSeq(q, 1, k - 1) \o SubSeq(q, k + 1, Len(q))

\* CopyFrame::precedes
Precedes(m, n) ==
  /\ Prio(m) = Prio(n)
  /\ LET behind == BehindOf(m, n) IN behind > 0 /\ behind < Counts \div 2

GoesBefore(f, g) ==
  LET Time(t) == IF ByClock THEN t ELSE Free(t) IN
  \/ Precedes(f.n, g.n)
  \/ /\ ~Precedes(g.n, f.n)
     /\ IF UrgentFirst /\ Rank(f.n) # Rank(g.n) THEN Rank(f.n) < Rank(g.n) ELSE Time(f.at) < Time(g.at)

\* RedundantRx::urgent_rank: the frames of which rank may go next, 3 for all. `urgent` has the buses with a stop or a slot in
\* the queue behind the slot.
UrgentRank(sl, urgent) ==
  LET first == MinOf({Rank(sl[b].n) : b \in Filled(sl)})
      isBehind == \E b \in urgent : sl[b].n = 0 \/ Rank(sl[b].n) # first
  IN  IF ~UrgentFirst \/ first = 2 \/ isBehind THEN 3 ELSE first
MayGo(sl, urgent, b) == UrgentRank(sl, urgent) \in {3, Rank(sl[b].n)}

\* RedundantRx::choose: `k` buses after `turn` were looked at. `next` and `gap` are the best frames so far, 0 for none.
\* `urgent` is as for UrgentRank. The answer `isBehind` is for a stop or a slot out of the queue (RedundantRx::next_urgent).
RECURSIVE Choose(_, _, _, _, _)
Choose(sl, urgent, k, next, gap) ==
  IF k = Buses THEN
    IF next = 0 \/ (OldestOfAll /\ gap # 0 /\ GoesBefore(sl[gap], sl[next]))
    THEN [bus |-> gap, passes |-> TRUE, isGap |-> TRUE, isBehind |-> FALSE]
    ELSE [bus |-> next, passes |-> TRUE, isGap |-> FALSE, isBehind |-> FALSE]
  ELSE
    LET b == ((turn - 1 + k) % Buses) + 1
        found == Find(sl[b], b)
        IsFirst(best) == best = 0 \/ GoesBefore(sl[b], sl[best])
    IN
    IF sl[b].n = 0 \/ ~MayGo(sl, urgent, b) THEN Choose(sl, urgent, k + 1, next, gap)
    ELSE IF Free(sl[b].at) - OldestIn(sl, AgeRank(sl[b].n)) > Known THEN
      IF Rank(sl[b].n) = 2 /\ b \in urgent
      THEN [bus |-> b, passes |-> FALSE, isGap |-> FALSE, isBehind |-> TRUE]
      ELSE Choose(sl, urgent, k + 1, next, gap)
    ELSE IF found.kind # "First" THEN [bus |-> b, passes |-> FALSE, isGap |-> FALSE, isBehind |-> FALSE]
    ELSE IF found.gap THEN Choose(sl, urgent, k + 1, next, IF IsFirst(gap) THEN b ELSE gap)
    ELSE IF ~OlderFirst THEN [bus |-> b, passes |-> TRUE, isGap |-> FALSE, isBehind |-> FALSE]
    ELSE Choose(sl, urgent, k + 1, IF IsFirst(next) THEN b ELSE next, gap)

\* CopyMatcher::drop_old. How many of the oldest frames go; `copyOf` stays.
RECURSIVE Dropped(_, _, _, _)
Dropped(k, all, copyOf, to) ==
  IF k = Len(ring) \/ (~all /\ (copyOf = k + 1 \/ ReadBefore(to, AgeRank(ring[k + 1].n)) - Free(ring[k + 1].at) <= Known)) THEN k
  ELSE Dropped(k + 1, all, copyOf, to)

\* RedundantRx::take and take_urgent, with CopyMatcher::take_beside: the frame `f` of bus `b`, out of its slot or its queue
Take(sl, b, f) ==
  LET rank == AgeRank(f.n)
      found == Find(f, b)
      copyOf == IF found.kind = "Copy" THEN found.at ELSE 0
      to == OldestBeside(sl, f)
      readNow == [readTo EXCEPT ![rank] = Max(@, to)]
      gone == Dropped(0, rank = 2 /\ to - lastCame > Known, copyOf, readNow)
      kept == SubSeq(ring, gone + 1, Len(ring))
      room == IF Len(kept) = Frames THEN Tail(kept) ELSE kept
  IN
  /\ readTo' = readNow
  /\ lastCame' = Max(lastCame, Free(f.at))
  /\ ring' = CASE found.kind = "First" -> Append(room, [n |-> f.n, at |-> f.at, buses |-> {b}])
               [] found.kind = "Copy"  -> [kept EXCEPT ![copyOf - gone].buses = @ \cup {b}]
               [] OTHER                -> kept
  /\ out' = IF found.kind = "First" THEN Append(out, f.n) ELSE out
  /\ slot' = [sl EXCEPT ![b] = SelectSeq(@, LAMBDA g : g # f)]
  /\ turn' = (b % Buses) + 1
  \* a frame to pass on ends RedundantRx::receive, and the program may be away before it calls that again
  /\ pc' = [at |-> IF found.kind = "First" THEN "start" ELSE "fill", bus |-> 1, had |-> 0, take |-> 0]

\* RedundantRx::fill for one bus that shows `front`, and that has `count` frames of the queue `q` to give, or `last` after the next
\* interrupt. It reads on while it shows no frame of the rank that is next (Fronts::room_for). The interrupt may come after
\* CanRx::next_priority told the rank: a stop or a slot is then read instead. The answer has all the results.
Places == IF ShowsEachRank THEN 3 ELSE 1
RECURSIVE Fill(_, _, _, _, _)
Fill(front, q, count, last, isNew) ==
  LET next == NextIn(q, count)
      hasRoom == /\ Len(front) < Places
                 /\ front # <<>> => \A k \in DOMAIN front : Rank(front[k].n) # Rank(q[next].n)
      late == NextIn(q, last)
  IN  IF count = 0 \/ ~hasRoom THEN {[front |-> front, q |-> q, isNew |-> isNew]}
      ELSE Fill(Append(front, q[next]), RemoveAt(q, next), count - 1, last - 1, isNew \/ IsNew(q[next]))
           \cup IF front = <<>> \/ last = count \/ Rank(q[late].n) >= Rank(q[next].n) THEN {}
                ELSE Fill(Append(front, q[late]), RemoveAt(q, late), last - 1, last - 1, TRUE)
FillAll(front, q, has) ==
  LET seen == Seen(q, has)
      last == IF HasUrgent THEN seen ELSE {Len(q)}
  IN  UNION {Fill(front, q, c[1], c[2], FALSE) : c \in {c \in seen \X last : c[1] <= c[2]}}
CountOf(sl) == Cardinality({p \in Bus \X (1..3) : p[2] <= Len(sl[p[1]])})

\* How many frames of each queue the receiver finds, when it asks whether a stop or a slot is behind the frame that a bus shows
UrgentCounts(q, has) ==
  IF ShowsEachRank \/ ~HasUrgent THEN {[b \in Bus |-> 0]}
  ELSE {c \in [Bus -> UNION {{0} \cup Seen(q[b], has) : b \in Bus}] :
          \A b \in Bus : c[b] \in (IF IsUrgent(q[b], Len(q[b])) THEN Seen(q[b], has) ELSE {0})}

\* RedundantRx::next after a look at all buses: take the chosen frame, or look again first. `q` and `has` are the queues and
\* `brought` by now. Without `ShowsEachRank` that look may bring a stop or a slot behind the frame that a bus shows, and the
\* frame that was chosen goes all the same.
Decide(sl, q, has) ==
  \E count \in UrgentCounts(q, has) :
  LET urgent == {b \in Bus : IsUrgent(q[b], count[b])}
      row == IF ShowsEachRank THEN Row(sl, MinOf({Rank(f.n) : f \in UNION {Range(sl[b]) : b \in Bus}}))
             ELSE [b \in Bus |-> IF sl[b] = <<>> THEN Empty ELSE sl[b][1]]
      had == CountOf(sl)
      isSame == pc.at = "again" /\ pc.had = had
      next == IF isSame THEN [bus |-> pc.take, passes |-> TRUE, isGap |-> FALSE, isBehind |-> FALSE]
              ELSE Choose(row, urgent, 0, 0, 0)
      place == NextIn(q[next.bus], count[next.bus])
  IN
  /\ brought' = (has \/ \E b \in urgent : IsNew(q[b][NextIn(q[b], count[b])]))
  /\ rxq' = IF next.isBehind THEN [q EXCEPT ![next.bus] = RemoveAt(@, place)] ELSE q
  /\ IF LookAgain /\ (next.isGap \/ (LookAlways /\ next.passes)) /\ Filled(row) # Bus /\ ~isSame
     THEN /\ pc' = [at |-> "again", bus |-> 1, had |-> had, take |-> next.bus]
          /\ slot' = sl
          /\ UNCHANGED <<turn, ring, lastCame, readTo, out>>
     ELSE Take(sl, next.bus, IF next.isBehind THEN q[next.bus][place] ELSE row[next.bus])

\* RedundantRx::wait: a bus brings a frame while all slots are empty
ReceiverWakes ==
  /\ phase = "receiver" /\ UNCHANGED phase
  /\ pc.at = "wait"
  /\ \E b \in Bus : \E count \in Seen(rxq[b], brought) \ {0} :
       LET k == NextIn(rxq[b], count) IN
       /\ brought' = (brought \/ IsNew(rxq[b][k]))
       /\ slot' = [slot EXCEPT ![b] = <<rxq[b][k]>>]
       /\ rxq' = [rxq EXCEPT ![b] = RemoveAt(@, k)]
  /\ pc' = [at |-> "fill", bus |-> 1, had |-> 0, take |-> 0]
  /\ UNCHANGED <<now, senderVars, drv, turn, ring, lastCame, readTo, out, block, stopped, left, limitVars, overloaded>>

\* RedundantRx::fill looks at one bus. An interrupt may come before it looks at the next one. After the last bus the receiver
\* decides, or it waits when no bus shows a frame. A bus without room or with an empty queue takes no step.
ReceiverLooks ==
  /\ pc.at # "wait"
  /\ phase = "receiver" /\ UNCHANGED phase
  /\ LET todo == {b \in Bus : b >= pc.bus /\ rxq[b] # <<>> /\ Len(slot[b]) < Places}
         b == MinOf(todo)
         Settle(sl, q, has) ==
           IF \A o \in Bus : sl[o] = <<>> THEN
             /\ pc' = [at |-> "wait", bus |-> 1, had |-> 0, take |-> 0]
             \* CopyMatcher::all_read
             /\ readTo' = [rank \in 0..2 |-> ReadBefore(readTo, 0)]
             /\ rxq' = q /\ brought' = has
             /\ UNCHANGED <<slot, turn, ring, lastCame, out>>
           ELSE Decide(sl, q, has)
     IN
     IF todo = {} THEN Settle(slot, rxq, brought)
     ELSE \E read \in FillAll(slot[b], rxq[b], brought) :
       LET sl == [slot EXCEPT ![b] = read.front]
           q == [rxq EXCEPT ![b] = read.q]
           broughtNow == brought \/ read.isNew
       IN
       IF todo = {b} THEN Settle(sl, q, broughtNow)
       ELSE /\ slot' = sl /\ rxq' = q /\ brought' = broughtNow
            /\ pc' = [pc EXCEPT !.bus = b + 1, !.at = IF @ = "start" THEN "fill" ELSE @]
            /\ UNCHANGED <<turn, ring, lastCame, readTo, out>>
  /\ UNCHANGED <<now, senderVars, drv, block, stopped, left, limitVars, overloaded>>

----------------------------------------------------------------------------
(* The time *)

\* A task that has to look at the queues does so within a tick. A frame that did not end is delayed.
BusesDone ==
  /\ phase = "buses" /\ phase' = "receiver" /\ UNCHANGED brought
  /\ ~mustLook
  /\ LET held == Cardinality({i \in Bus : drv[i].wire})
     IN  held <= left.delay /\ left' = [left EXCEPT !.delay = @ - held]
  /\ drv' = [i \in Bus |-> [drv[i] EXCEPT !.wire = FALSE]]
  /\ UNCHANGED <<now, senderVars, rxq, rxVars, block, stopped, limitVars, overloaded>>

\* CanHold for one bus at the begin of the next tick: Hold::close drops the slots that wait, and Hold::start_slot gives the
\* controller a new one. That one waits behind the stops and the slots that a stop took back.
BlockSteps(d) ==
  LET at == now + 1 - BlockAt
      closed == IF at # BlockLen \/ ~DropsSlots THEN d
                ELSE EndAttempt(d, [d EXCEPT !.slots = <<>>], 1)
      due == SelectSeq([k \in DOMAIN SlotAt |-> k], LAMBDA k : SlotAt[k] = at)
      isPassing == ~SlotWaits /\ Len(d.stops) > 1
  IN  IF SlotAt = <<>> THEN d
      ELSE IF due = <<>> THEN closed
      ELSE [closed EXCEPT !.slots = IF isPassing THEN <<SlotNo(due[1])>> \o @ ELSE Append(@, SlotNo(due[1]))]
\* In the next tick the driver has a frame that may go out
HasNext(d) ==
  LET isHeld == SlotAt # <<>> /\ now + 1 >= BlockAt /\ now + 1 < BlockAt + BlockLen
  IN  d.ghost # 0 \/ d.lock # 0 \/ d.stops # <<>> \/ d.slots # <<>> \/ (d.q # <<>> /\ ~isHeld)

\* The receiver is behind by ReadLag at most, and a tick passes only between two calls of RedundantRx::receive or while
\* it waits: the looks of one poll take much less than a frame.
Tick ==
  /\ phase = "receiver" /\ phase' = "buses" /\ brought' = FALSE
  /\ pc.at \in {"start", "wait"}
  /\ \A b \in Bus :
       /\ \A f \in Range(slot[b]) : now - f.at < ReadLag
       /\ rxq[b] # <<>> => now - rxq[b][1].at < ReadLag
  /\ now' = now + 1
  /\ mustLook' = (lookSet \/ cur.n # 0)
  \* the hold begins: an ordinary frame may be on the wire, and is sent all the same
  /\ \E locks \in [Bus -> {0} \cup IF SlotAt # <<>> /\ now + 1 = BlockAt THEN {d.q[1] : d \in {drv[i] : i \in {i \in Bus : drv[i].q # <<>>}}} ELSE {}] :
       /\ \A i \in Bus : locks[i] # 0 => locks[i] = OnWire(drv[i]) /\ Rank(locks[i]) = 2 /\ drv[i].ghostLeft < 2 /\ ~drv[i].broken
       /\ drv' = [i \in Bus |->
            LET d == drv[i]
                ends == d.ghost # 0 /\ d.ghostLeft = 1
                d1 == [d EXCEPT !.ghost = IF ends THEN 0 ELSE @, !.ghostLeft = Max(@ - 1, 0), !.lock = locks[i]]
                d2 == BlockSteps(d1)
            IN  [d2 EXCEPT !.wire = d2.on /\ ~d2.broken /\ HasNext(d2)]]
  /\ excused' = IF Good = 0 THEN excused ELSE excused \cup {n \in Range(drv[Good].slots) : n \notin Range(drv'[Good].slots)}
  /\ block' = IF BlockLen > 0 /\ now + 1 = BlockAt THEN BlockAt ELSE block
  /\ UNCHANGED <<script, newest, tx, cur, lookSet, rxq, rxVars, stopped, left, missed, strays, overloaded>>

----------------------------------------------------------------------------

Init ==
  /\ now = 0
  /\ script \in Scripts
  /\ newest = 0
  /\ tx = [i \in Bus |-> [part |-> "Full", last |-> 0, sent |-> 0, lacks |-> 0, moved |-> 0, outSince |-> 0,
                          passed |-> <<>>, due |-> 0, looked |-> 0]]
  /\ cur = NoSend
  /\ lookSet = FALSE
  /\ mustLook = FALSE
  /\ drv = [i \in Bus |-> [q |-> <<>>, slots |-> <<>>, stops |-> <<>>, lock |-> 0, delivered |-> 0,
                           elsewhere |-> 0, giveUp |-> <<>>, ghost |-> 0, ghostLeft |-> 0, on |-> TRUE, broken |-> FALSE,
                           wire |-> FALSE, offs |-> 0, unsent |-> -1]]
  /\ rxq = [i \in Bus |-> <<>>]
  /\ slot = [i \in Bus |-> <<>>]
  /\ turn = 1
  /\ pc = [at |-> "wait", bus |-> 1, had |-> 0, take |-> 0]
  /\ ring = <<>>
  /\ lastCame = 0
  /\ readTo = [rank \in 0..2 |-> 0]
  /\ block = -1
  /\ stopped = 0
  /\ out = <<>>
  /\ left = [delay |-> MaxDelay, off |-> MaxOff, breaks |-> MaxBreaks, missed |-> MaxMissed, twice |-> MaxTwice]
  /\ missed = [i \in Bus |-> {}]
  /\ strays = {}
  /\ excused = {}
  /\ overloaded = FALSE
  /\ phase = "buses"
  /\ brought = FALSE

Next ==
  \/ Tick
  \/ BusesDone
  \/ SenderBegins
  \/ SenderLooks
  \/ SenderStops
  \/ \E i \in Bus : Sends(i) \/ GoesOff(i) \/ Breaks(i) \/ WorksAgain(i)
  \/ ReceiverWakes
  \/ ReceiverLooks

Spec == Init /\ [][Next]_vars

----------------------------------------------------------------------------
(* The properties *)

Of(rank) == {i \in DOMAIN out : Rank(out[i]) = rank}
Once(rank) == \A i, j \in Of(rank) : i < j => out[i] # out[j]
Ordered(rank) == \A i, j \in Of(rank) : i < j /\ Prio(out[i]) = Prio(out[j]) => out[i] <= out[j]

\* 1. No message is delivered twice.
DeliveredOnce == Once(2)

\* What is left of it when a sender repeats a frame that the receiver has (MaxTwice): no other frame of the priority came
\* in between, so RxCounts, behind the merge, sees the last count and the same bytes again and drops the frame.
RepeatsAreSeen ==
  \A i, j \in DOMAIN out : i < j /\ out[i] = out[j] =>
    \A k \in i..j : Prio(out[k]) = Prio(out[i]) => out[k] = out[i]

\* 3. Frames of one priority arrive in their order.
InOrder == Ordered(2)

IsOnItsWay(n) ==
  \/ Rank(n) = 2 /\ (n > newest \/ cur.n = n)
  \/ \E i \in Bus :
       \/ n \in Range(drv[i].q) \cup Range(drv[i].slots) \cup Range(drv[i].stops)
       \/ drv[i].ghost = n \/ \E f \in Range(slot[i]) : f.n = n
       \/ \E k \in DOMAIN rxq[i] : rxq[i][k].n = n
Comes(n) == n \in Range(out) \/ n \in excused \/ IsOnItsWay(n)

\* 2. Nothing is lost while bus Good works all the time. The documented limits are `excused` and `overloaded`.
NothingLost == Good # 0 /\ ~overloaded => \A n \in 1..Len(script) : Comes(n)

\* 4. No other ordinary frame comes between two frames of a split message. The documented limit is `strays`: the receiver
\* alone missed the frame, or a later part of the message, on the bus that is ahead.
SplitWhole ==
  \A i, j, k \in Of(2) :
    i < j /\ j < k /\ Msg(out[i]) = Msg(out[k]) =>
      Msg(out[j]) = Msg(out[i]) \/ out[j] \in strays \/ out[k] \in strays

\* 5. A stop is delivered once, 6. in the order in which they were sent, and 7. always while bus Good works.
StopOnce == Once(0)
StopsInOrder == Ordered(0)
StopArrives == Good # 0 => \A k \in 1..stopped : Comes(StopNo(k))

\* 8. No value of a slot is delivered twice, 9. none after a newer one, and 10. none is lost that bus Good sent.
SlotOnce == Once(1)
SlotsInOrder == Ordered(1)
SlotArrives == Good # 0 => \A k \in DOMAIN SlotAt : block >= 0 /\ now >= block + SlotAt[k] => Comes(SlotNo(k))

\* 11. No slot value is sent late: at most the attempt goes on that was on the wire as the block ended.
SlotsInTime ==
  \A b \in Bus : \A f \in Range(slot[b]) \cup Range(rxq[b]) : Rank(f.n) = 1 => f.at <= block + BlockLen

\* 12. Each bus sends stops and slots in their order. Without it, the copy of another bus could hide the fault.
UrgentInOrder ==
  \A b \in Bus : \A j, k \in DOMAIN rxq[b] :
    j < k /\ Rank(rxq[b][j].n) < 2 /\ Rank(rxq[b][j].n) = Rank(rxq[b][k].n) => rxq[b][j].n <= rxq[b][k].n

\* 13. The receiver delivers no ordinary frame while it has read a stop or a slot, nor while one waits behind a frame that is
\* too far ahead to go.
UrgentPasses ==
  [][ LET hasOrdinary == Len(out') > Len(out) /\ Rank(out'[Len(out')]) = 2
          taken == ring'[Len(ring')]
          IsUrgentBehind(b) ==
            /\ \E f \in Range(slot'[b]) : Rank(f.n) = 2 /\ Free(f.at) - Free(taken.at) > Known
            /\ \E f \in Range(rxq'[b]) : Rank(f.n) < 2 /\ f.at < now - 1
      IN  hasOrdinary => \A b \in Bus : ~IsUrgentBehind(b) /\ \A f \in Range(slot'[b]) : Rank(f.n) = 2 ]_vars

----------------------------------------------------------------------------
(* The view: states that differ only in what no later step can tell apart are one state. A time counts by its age, up  *)
(* to the longest one that a rule compares, and what a bus sent long ago counts while another bus still has it.        *)

AgeUpTo(t, max) == Min(now - t, max + 1)
TxAge(t, max) == Min(SenderNow - t, max + 1)
FrameAge == ReadLag + Known + BlockLen

\* Another bus may still have frame `n` or one before it
Matters(i, n) == \E o \in Bus \ {i} : tx[o].part # "Out" /\ tx[o].sent < n

ViewOfTx(i) ==
  LET b == tx[i]
      waits == Waiting(drv[i]) > 0
      isOut == b.part = "Out" /\ ~waits
  IN  << b.part,
         IF isOut THEN 0 ELSE b.last,
         IF isOut THEN 0 ELSE b.sent,
         IF b.part = "Full" THEN 0 ELSE b.lacks,
         IF Matters(i, b.due) THEN b.due ELSE 0,
         IF waits THEN TxAge(b.moved, Window * Max(StuckWindows, BusyWindows)) ELSE 0,
         IF b.part \in {"Full", "Trial"} THEN 0 ELSE TxAge(b.outSince, Window * RetryWindows),
         IF waits \/ b.sent < b.last THEN TxAge(b.looked, Window) ELSE 0,
         IF b.passed # <<>> /\ Matters(i, b.passed[Len(b.passed)].number)
         THEN [k \in DOMAIN b.passed |-> <<b.passed[k].number, TxAge(b.passed[k].at, Window)>>] ELSE <<>> >>

\* The oldest frame that the receiver has not taken. It knows no frame that is two windows older.
Unread == {now} \cup {f.at : f \in Shown} \cup {rxq[b][1].at : b \in {b \in Bus : rxq[b] # <<>>}}
RECURSIVE Forgotten(_, _)
Forgotten(k, to) == IF k < Len(ring) /\ to - Free(ring[k + 1].at) > Known THEN Forgotten(k + 1, to) ELSE k

\* No unread frame is older than `Oldest`, and later frames aren't either. So all times up to it are one for CopyMatcher::read_to,
\* as a frame is late only two windows before that, and one for the last frame that came, once all others are stale to it.
Oldest == Free(MinOf(Unread))
ReadAhead(t) == Max(t - Oldest, 0)
CameAhead(t) == Max(t - Oldest, -Known - 1)

\* What a bus delivered counts while a stop waits on another one
ViewOfDriver(i) ==
  LET d == drv[i] IN
  << [d EXCEPT !.unsent = IF d.offs = 1 THEN @ ELSE -1, !.giveUp = [k \in DOMAIN @ |-> <<@[k].last, @[k].at - now>>],
               !.elsewhere = IF d.stops = <<>> THEN 0 ELSE @,
               !.delivered = IF \E o \in Bus \ {i} : drv[o].stops # <<>> THEN @ ELSE 0] >>

View ==
  << script, stopped, newest, lookSet, mustLook, turn, pc, out, left, missed, strays, excused, overloaded, phase, brought,
     [i \in Bus |-> ViewOfDriver(i)],
     [i \in Bus |-> ViewOfTx(i)],
     <<cur.n, cur.open, cur.taken, IF cur.n = 0 THEN 0 ELSE TxAge(cur.start, SendTimeout)>>,
     [i \in Bus |-> [k \in DOMAIN rxq[i] |-> <<rxq[i][k].n, now - rxq[i][k].at>>]],
     [i \in Bus |-> [k \in DOMAIN slot[i] |-> <<slot[i][k].n, now - slot[i][k].at>>]],
     LET gone == Forgotten(0, Oldest)
     IN  [k \in 1..(Len(ring) - gone) |->
            <<ring[k + gone].n, AgeUpTo(ring[k + gone].at, FrameAge), ring[k + gone].buses>>],
     CameAhead(lastCame), [r \in 0..2 |-> ReadAhead(readTo[r])],
     IF BlockLen = 0 THEN 0 ELSE Min(now - BlockAt, FrameAge + BlockLen + 1) >>
=============================================================================
