---------------------------- MODULE RedundantCan ----------------------------
(***************************************************************************)
(* How redundant CAN merges its buses: one sender, 2 or 3 buses and one    *)
(* receiver. The rules are those of CopySender, CopyMatcher and CopyWindow *)
(* (ww_link/src/can/redundant.rs) and of RedundantTx and RedundantRx       *)
(* (ww_device/src/can/redundant.rs). README.md says what is left out.      *)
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
  LookAlways      \* afc76e871: look again before a frame that follows its priority passes, too

ASSUME Buses \in 2..8 /\ Good \in 0..Buses
\* a sixth is the least that leaves room for a look and a cancelled frame on the wire
ASSUME Counts >= 6 /\ Counts % 2 = 0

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
  \* what happened: delivered frames, faults left, the documented limits
  out, left, missed, strays, excused, overloaded,
  \* whose turn it is in this tick: "buses", with the sender, or "receiver"
  phase,
  \* an interrupt ran in this tick: it brought every frame of the ticks before to the queues, on all buses
  brought

senderVars == <<script, newest, tx, cur, lookSet, mustLook>>
rxVars     == <<slot, turn, pc, ring, lastCame, readTo, out>>
limitVars  == <<missed, strays, excused>>
vars == <<now, senderVars, drv, rxq, rxVars, block, left, limitVars, overloaded, phase, brought>>

Bus == 1..Buses
\* CopyWindow: half of the counts less one, in frames. The receiver knows a frame for two of them.
Behind == Counts \div 2 - 1
Window == Behind
Known  == 2 * Window

Max(a, b) == IF a > b THEN a ELSE b
Min(a, b) == IF a < b THEN a ELSE b
MinOf(S)  == CHOOSE x \in S : \A y \in S : x <= y
Range(s)  == {s[i] : i \in DOMAIN s}

Prio(n) == script[n][1]
Msg(n)  == script[n][2]
\* the transfer count in the identifier of frame n
CountsOf ==
  TLCEval([s \in Scripts |-> [n \in DOMAIN s |-> Cardinality({m \in 1..n-1 : s[m][1] = s[n][1]}) % Counts]])
Count(n) == CountsOf[script][n]
SameKey(m, n) == Prio(m) = Prio(n) /\ Count(m) = Count(n)
\* Key::behind: frames of the stream from m to `later`
BehindOf(m, later) == (Count(later) - Count(m) + Counts) % Counts

\* The time `t` without the block (Slots::free)
Free(t) ==
  IF BlockLen = 0 \/ block < 0 \/ t <= block THEN t
  ELSE IF t < block + BlockLen THEN block ELSE t - BlockLen

----------------------------------------------------------------------------
(* The sender: TxBus and CopySender. `d` is the driver of a bus, `b` the TxBus. *)

Waiting(d) == Len(d.q) + (IF d.ghost = 0 THEN 0 ELSE 1)

Leave(b, last) == [b EXCEPT !.part = "Out", !.lacks = last, !.outSince = now]

\* TxBus::sample. One sample for each quarter of a window.
Sample(passed, sent, before) ==
  IF passed # <<>> /\ (before - passed[Len(passed)].at) * 4 < Window
  THEN [passed EXCEPT ![Len(passed)].number = sent]
  ELSE Append(passed, [number |-> sent, at |-> before])

\* TxBus::count_sent
CountSent(b, unsent) ==
  LET sent == b.last - unsent IN
  IF sent > b.sent
  THEN [b EXCEPT !.sent = sent, !.moved = now, !.passed = Sample(b.passed, sent, b.looked)]
  ELSE b

\* TxBus::left
Left(b, d) ==
  IF b.part = "Out" THEN b
  ELSE LET counts == CountAtOff /\ d.unsent >= 0 /\ d.offs = 1
       IN  Leave(IF counts THEN CountSent(b, d.unsent) ELSE b, newest)

RECURSIVE Expire(_)
Expire(b) ==
  IF b.passed # <<>> /\ now - b.passed[1].at >= Window
  THEN Expire([b EXCEPT !.due = b.passed[1].number, !.passed = Tail(b.passed)])
  ELSE b

\* CopySender::follow
Follow(b, d) ==
  LET b1 == IF d.offs > 0 \/ ~d.on THEN Left(b, d) ELSE b
      b2 == IF b1.part = "Out" THEN b1 ELSE CountSent(b1, Waiting(d))
      b3 == [b2 EXCEPT !.looked = now, !.moved = IF Waiting(d) = 0 THEN now ELSE @]
  IN  Expire(b3)

\* The driver cancels all but the newest `keep`. The first one may be on the wire: that attempt ends by itself.
Cancel(d, keep) ==
  LET kept == Min(keep, Len(d.q))
      gone == Len(d.q) - kept
  IN  [d EXCEPT !.q = SubSeq(d.q, gone + 1, Len(d.q)),
                !.ghost = IF d.ghost = 0 /\ gone > 0 THEN d.q[1] ELSE @,
                !.ghostLeft = IF d.ghost = 0 /\ gone > 0 THEN 2 ELSE @]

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
  IN  TLCEval(TakeStuck(TLCEval(followed), 1))

\* CopySender::offer_missed: another bus has sent all that bus `i` lacks, or nothing for long
HasSent(s, i, o) ==
  Waiting(s.state[o]) = 0 \/ s.tx[o].sent >= s.tx[i].lacks
GaveUpOn(s, o) ==
  now - s.tx[o].moved >= Window * (IF drv[o].broken THEN StuckWindows ELSE BusyWindows)

Offer(s, i) ==
  LET b == s.tx[i]
      orSkip == IF s.cur.taken THEN "Skip" ELSE "Wait"
      others == Bus \ {i}
  IN
  IF b.part = "Full" THEN "Queue"
  ELSE IF ~s.state[i].on \/ Waiting(s.state[i]) > 0 THEN orSkip
  ELSE IF \A o \in others : HasSent(s, i, o) \/ GaveUpOn(s, o) THEN "Queue"
  ELSE IF b.part = "Trial" \/ now - b.outSince >= Window * RetryWindows THEN "Wait"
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
      hasRoom == s.drv[i].on /\ Waiting(s.drv[i]) < QueueLen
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
  LET isOver == now - s.cur.start >= SendTimeout
  IN  IF s.cur.open = {} \/ (isOver /\ s.cur.taken) THEN [s EXCEPT !.cur = NoSend]
      ELSE IF isOver THEN
        [s EXCEPT !.cur = NoSend,
                  !.tx = [i \in Bus |-> Leave(s.tx[i], s.newest)],
                  !.drv = [i \in Bus |-> Cancel(s.drv[i], 0)]]
      ELSE s

AfterLook(looked, sending, last) ==
  [tx |-> looked.tx, drv |-> looked.drv, over |-> looked.over, state |-> looked.drv, cur |-> sending,
   newest |-> last]

Put(s) ==
  /\ tx' = s.tx
  /\ drv' = s.drv
  /\ cur' = s.cur
  /\ newest' = s.newest
  /\ overloaded' = s.over
  \* a frame waits, or did when this look began
  /\ lookSet' = \E i \in Bus : Waiting(drv[i]) > 0 \/ Waiting(s.drv[i]) > 0
  /\ mustLook' = FALSE

\* The task that sends or takes frames back looks at the queues
SenderLooks ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ mustLook
  /\ LET s == AfterLook(Look, cur, newest)
     IN  Put(IF cur.n = 0 THEN s ELSE EndTry(OfferAll(s, 1)))
  /\ UNCHANGED <<now, script, rxq, rxVars, block, left, limitVars>>

\* The next frame: a look, CopySender::begin, and a try on each bus
SenderBegins ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ cur.n = 0
  /\ newest < Len(script)
  /\ LET n == newest + 1
         looked == Look
         Begin(b) == IF b.last = newest THEN b
                     ELSE IF b.part = "Full"
                     THEN [b EXCEPT !.part = "Behind", !.lacks = newest, !.outSince = now]
                     ELSE [b EXCEPT !.lacks = newest]
         begun == [looked EXCEPT !.tx = TLCEval([i \in Bus |-> Begin(looked.tx[i])])]
         sending == [n |-> n, start |-> now, open |-> Bus, taken |-> FALSE]
     IN  Put(EndTry(OfferAll(AfterLook(begun, sending, n), 1)))
  /\ UNCHANGED <<now, script, rxq, rxVars, block, left, limitVars>>

----------------------------------------------------------------------------
(* The buses *)

\* A change of a driver wakes a send that waits
Wake == mustLook' = (mustLook \/ cur.n # 0)

First(d) == IF d.ghost # 0 THEN d.ghost ELSE d.q[1]

\* The receiver has frame n, or could have read it before this tick
CameBefore(n) ==
  \/ n \in Range(out)
  \/ \E b \in Bus : (slot[b].n = n /\ slot[b].at < now) \/ \E k \in DOMAIN rxq[b] : rxq[b][k].n = n /\ rxq[b][k].at < now

\* Frame n came to the receiver on bus i. A frame that the receiver alone missed there comes behind it on another bus:
\* too late when both have one priority, else out of its place.
Arrives(n, i) ==
  /\ rxq' = [rxq EXCEPT ![i] = Append(@, [n |-> n, at |-> now])]
  /\ LET late == {m \in missed[i] : m < n /\ ~CameBefore(m)}
     IN  /\ strays' = strays \cup late
         /\ excused' = excused \cup {m \in late : Prio(m) = Prio(n)}
  /\ UNCHANGED missed

Sends(i) ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ drv[i].wire
  /\ LET d == drv[i]
         n == First(d)
         sent == IF d.ghost # 0 THEN [d EXCEPT !.ghost = 0, !.ghostLeft = 0, !.wire = FALSE]
                 ELSE [d EXCEPT !.q = Tail(d.q), !.wire = FALSE]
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
        /\ drv' = [drv EXCEPT ![i] = IF d.ghost # 0 THEN sent ELSE [d EXCEPT !.wire = FALSE]]
        /\ Arrives(n, i)
        /\ left' = [left EXCEPT !.twice = @ - 1]
  /\ Wake
  /\ UNCHANGED <<now, script, newest, tx, cur, lookSet, rxVars, block, overloaded>>

\* Bus-off: the driver drops what waits, and notes how many frames that were
GoesOff(i) ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ i # Good /\ left.off > 0 /\ drv[i].on
  /\ drv' = [drv EXCEPT ![i] = [@ EXCEPT !.q = <<>>, !.ghost = 0, !.ghostLeft = 0, !.wire = FALSE,
                                         !.on = FALSE, !.offs = Min(@ + 1, 2), !.unsent = Waiting(drv[i])]]
  /\ left' = [left EXCEPT !.off = @ - 1]
  /\ Wake
  /\ UNCHANGED <<now, script, newest, tx, cur, lookSet, rxq, rxVars, block, limitVars, overloaded>>

\* Nobody acknowledges any more
Breaks(i) ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ i # Good /\ left.breaks > 0 /\ ~drv[i].broken
  /\ drv' = [drv EXCEPT ![i].broken = TRUE, ![i].wire = FALSE]
  /\ left' = [left EXCEPT !.breaks = @ - 1]
  /\ Wake
  /\ UNCHANGED <<now, script, newest, tx, cur, lookSet, rxq, rxVars, block, limitVars, overloaded>>

WorksAgain(i) ==
  /\ phase = "buses" /\ UNCHANGED <<phase, brought>>
  /\ ~drv[i].on \/ drv[i].broken
  /\ drv' = [drv EXCEPT ![i].on = TRUE, ![i].broken = FALSE]
  /\ Wake
  /\ UNCHANGED <<now, script, newest, tx, cur, lookSet, rxq, rxVars, block, left, limitVars, overloaded>>

----------------------------------------------------------------------------
(* The receiver: CopyMatcher *)

IsStale(t) == Free(t) - lastCame > Known
Age(i, t) == Free(t) - Free(ring[i].at)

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
  ELSE IF seen.isPassed \/ readTo - Free(f.at) > Known THEN [kind |-> "Late"]
  ELSE IF seen.newestAt = 0 THEN [kind |-> "First", gap |-> TRUE]
  ELSE IF isLate THEN [kind |-> "Late"]
  ELSE [kind |-> "First", gap |-> BehindOf(last, f.n) # 1]

----------------------------------------------------------------------------
(* The receiver: RedundantRx. A slot holds a frame, or n = 0. *)

Empty == [n |-> 0, at |-> 0]
Filled(sl) == {b \in Bus : sl[b].n # 0}
OldestIn(sl) == MinOf({Free(sl[b].at) : b \in Filled(sl)})

\* CopyFrame::precedes
Precedes(m, n) ==
  /\ Prio(m) = Prio(n)
  /\ LET behind == BehindOf(m, n) IN behind > 0 /\ behind < Counts \div 2

GoesBefore(f, g) ==
  LET Time(t) == IF ByClock THEN t ELSE Free(t) IN
  \/ Precedes(f.n, g.n)
  \/ ~Precedes(g.n, f.n) /\ Time(f.at) < Time(g.at)

\* RedundantRx::choose: `k` buses after `turn` were looked at. `next` and `gap` are the best frames so far, 0 for none.
RECURSIVE Choose(_, _, _, _)
Choose(sl, k, next, gap) ==
  IF k = Buses THEN
    IF next = 0 \/ (OldestOfAll /\ gap # 0 /\ GoesBefore(sl[gap], sl[next])) THEN [bus |-> gap, passes |-> TRUE, isGap |-> TRUE]
    ELSE [bus |-> next, passes |-> TRUE, isGap |-> FALSE]
  ELSE
    LET b == ((turn - 1 + k) % Buses) + 1
        found == Find(sl[b], b)
        IsFirst(best) == best = 0 \/ GoesBefore(sl[b], sl[best])
    IN
    IF sl[b].n = 0 \/ Free(sl[b].at) - OldestIn(sl) > Known THEN Choose(sl, k + 1, next, gap)
    ELSE IF found.kind # "First" THEN [bus |-> b, passes |-> FALSE, isGap |-> FALSE]
    ELSE IF found.gap THEN Choose(sl, k + 1, next, IF IsFirst(gap) THEN b ELSE gap)
    ELSE IF ~OlderFirst THEN [bus |-> b, passes |-> TRUE, isGap |-> FALSE]
    ELSE Choose(sl, k + 1, IF IsFirst(next) THEN b ELSE next, gap)

\* CopyMatcher::drop_old. How many of the oldest frames go; `copyOf` stays.
RECURSIVE Dropped(_, _, _, _)
Dropped(k, all, copyOf, to) ==
  IF k = Len(ring) \/ (~all /\ (copyOf = k + 1 \/ to - Free(ring[k + 1].at) <= Known)) THEN k
  ELSE Dropped(k + 1, all, copyOf, to)

\* RedundantRx::take with CopyMatcher::take_beside
Take(sl, b) ==
  LET f == sl[b]
      found == Find(f, b)
      copyOf == IF found.kind = "Copy" THEN found.at ELSE 0
      to == OldestIn(sl)
      readNow == Max(readTo, to)
      gone == Dropped(0, to - lastCame > Known, copyOf, readNow)
      kept == SubSeq(ring, gone + 1, Len(ring))
      room == IF Len(kept) = Frames THEN Tail(kept) ELSE kept
  IN
  /\ readTo' = readNow
  /\ lastCame' = Max(lastCame, Free(f.at))
  /\ ring' = CASE found.kind = "First" -> Append(room, [n |-> f.n, at |-> f.at, buses |-> {b}])
               [] found.kind = "Copy"  -> [kept EXCEPT ![copyOf - gone].buses = @ \cup {b}]
               [] OTHER                -> kept
  /\ out' = IF found.kind = "First" THEN Append(out, f.n) ELSE out
  /\ slot' = [sl EXCEPT ![b] = Empty]
  /\ turn' = (b % Buses) + 1
  \* a frame to pass on ends RedundantRx::receive, and the program may be away before it calls that again
  /\ pc' = [at |-> IF found.kind = "First" THEN "start" ELSE "fill", bus |-> 1, had |-> 0]

\* RedundantRx::next after a look at all buses: take the chosen frame, or look again first
Decide(sl) ==
  LET next == Choose(sl, 0, 0, 0)
      had == Cardinality(Filled(sl))
  IN
  IF LookAgain /\ (next.isGap \/ (LookAlways /\ next.passes)) /\ had < Buses /\ ~(pc.at = "again" /\ pc.had = had)
  THEN /\ pc' = [at |-> "again", bus |-> 1, had |-> had]
       /\ slot' = sl
       /\ UNCHANGED <<turn, ring, lastCame, readTo, out>>
  ELSE Take(sl, next.bus)

\* The frame `f` came to its controller in this tick or in the last one: an interrupt brings it
IsNew(f) == f.at >= now - 1
MayBeUnseen(f) == f.at = now \/ (f.at = now - 1 /\ ~brought)

\* RedundantRx::wait: a bus brings a frame while all slots are empty
ReceiverWakes ==
  /\ phase = "receiver" /\ UNCHANGED phase
  /\ pc.at = "wait"
  /\ \E b \in Bus :
       /\ rxq[b] # <<>>
       /\ brought' = (brought \/ IsNew(rxq[b][1]))
       /\ slot' = [slot EXCEPT ![b] = Head(rxq[b])]
       /\ rxq' = [rxq EXCEPT ![b] = Tail(@)]
  /\ pc' = [at |-> "fill", bus |-> 1, had |-> 0]
  /\ UNCHANGED <<now, senderVars, drv, turn, ring, lastCame, readTo, out, block, left, limitVars, overloaded>>

\* RedundantRx::fill looks at one bus. Anything may happen before it looks at the next one.
ReceiverLooks ==
  /\ pc.at # "wait"
  /\ phase = "receiver" /\ UNCHANGED phase
  /\ \E has \in BOOLEAN :
     LET empty == {b \in Bus : b >= pc.bus /\ slot[b].n = 0}
         b == MinOf(empty)
         sl == IF has THEN [slot EXCEPT ![b] = Head(rxq[b])] ELSE slot
         isLast == empty = {b}
     IN
     /\ IF has THEN rxq[b] # <<>> ELSE rxq[b] # <<>> => MayBeUnseen(rxq[b][1])
     /\ brought' = (brought \/ (has /\ IsNew(rxq[b][1])))
     /\ rxq' = IF has THEN [rxq EXCEPT ![b] = Tail(@)] ELSE rxq
     /\ IF ~isLast THEN
          /\ slot' = sl
          /\ pc' = [pc EXCEPT !.bus = b + 1, !.at = IF @ = "start" THEN "fill" ELSE @]
          /\ UNCHANGED <<turn, ring, lastCame, readTo, out>>
        ELSE IF Filled(sl) = {} THEN
          /\ pc' = [at |-> "wait", bus |-> 1, had |-> 0]
          /\ UNCHANGED <<slot, turn, ring, lastCame, readTo, out>>
        ELSE Decide(sl)
  /\ UNCHANGED <<now, senderVars, drv, block, left, limitVars, overloaded>>

----------------------------------------------------------------------------
(* The time *)

\* A task that has to look at the queues does so within a tick. A frame that did not end is delayed.
BusesDone ==
  /\ phase = "buses" /\ phase' = "receiver" /\ UNCHANGED brought
  /\ ~mustLook
  /\ LET held == Cardinality({i \in Bus : drv[i].wire})
     IN  held <= left.delay /\ left' = [left EXCEPT !.delay = @ - held]
  /\ drv' = [i \in Bus |-> [drv[i] EXCEPT !.wire = FALSE]]
  /\ UNCHANGED <<now, senderVars, rxq, rxVars, block, limitVars, overloaded>>

\* The receiver is behind by ReadLag at most, and a tick passes only between two calls of RedundantRx::receive or while
\* it waits: the looks of one poll take much less than a frame.
Tick ==
  /\ phase = "receiver" /\ phase' = "buses" /\ brought' = FALSE
  /\ pc.at \in {"start", "wait"}
  /\ \A b \in Bus :
       /\ slot[b].n # 0 => now - slot[b].at < ReadLag
       /\ rxq[b] # <<>> => now - rxq[b][1].at < ReadLag
  /\ now' = now + 1
  /\ mustLook' = (lookSet \/ cur.n # 0)
  /\ drv' = [i \in Bus |->
       LET d == drv[i]
           ends == d.ghost # 0 /\ d.ghostLeft = 1
           d1 == [d EXCEPT !.ghost = IF ends THEN 0 ELSE @, !.ghostLeft = Max(@ - 1, 0)]
       IN  [d1 EXCEPT !.wire = d1.on /\ ~d1.broken /\ Waiting(d1) > 0]]
  /\ block' = IF BlockLen > 0 /\ now + 1 = BlockAt THEN BlockAt ELSE block
  /\ UNCHANGED <<script, newest, tx, cur, lookSet, rxq, rxVars, left, limitVars, overloaded>>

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
  /\ drv = [i \in Bus |-> [q |-> <<>>, ghost |-> 0, ghostLeft |-> 0, on |-> TRUE, broken |-> FALSE,
                           wire |-> FALSE, offs |-> 0, unsent |-> -1]]
  /\ rxq = [i \in Bus |-> <<>>]
  /\ slot = [i \in Bus |-> Empty]
  /\ turn = 1
  /\ pc = [at |-> "wait", bus |-> 1, had |-> 0]
  /\ ring = <<>>
  /\ lastCame = 0
  /\ readTo = 0
  /\ block = -1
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
  \/ \E i \in Bus : Sends(i) \/ GoesOff(i) \/ Breaks(i) \/ WorksAgain(i)
  \/ ReceiverWakes
  \/ ReceiverLooks

Spec == Init /\ [][Next]_vars

----------------------------------------------------------------------------
(* The properties *)

\* 1. No message is delivered twice.
DeliveredOnce == \A i, j \in DOMAIN out : i < j => out[i] # out[j]

\* What is left of it when a sender repeats a frame that the receiver has (MaxTwice): no other frame of the priority came
\* in between, so RxCounts, behind the merge, sees the last count and the same bytes again and drops the frame.
RepeatsAreSeen ==
  \A i, j \in DOMAIN out : i < j /\ out[i] = out[j] =>
    \A k \in i..j : Prio(out[k]) = Prio(out[i]) => out[k] = out[i]

\* 3. Frames of one priority arrive in their order.
InOrder == \A i, j \in DOMAIN out : i < j /\ Prio(out[i]) = Prio(out[j]) => out[i] <= out[j]

IsOnItsWay(n) ==
  \/ n > newest \/ cur.n = n
  \/ \E i \in Bus :
       \/ n \in Range(drv[i].q) \/ drv[i].ghost = n \/ slot[i].n = n
       \/ \E k \in DOMAIN rxq[i] : rxq[i][k].n = n

\* 2. Nothing is lost while bus Good works all the time. The documented limits are `excused` and `overloaded`.
NothingLost ==
  Good # 0 /\ ~overloaded => \A n \in 1..Len(script) : n \in Range(out) \/ n \in excused \/ IsOnItsWay(n)

\* 4. No other frame comes between two frames of a split message. The documented limit is `strays`: the receiver alone
\* missed the frame, or a later part of the message, on the bus that is ahead.
SplitWhole ==
  \A i, j, k \in DOMAIN out :
    i < j /\ j < k /\ Msg(out[i]) = Msg(out[k]) =>
      Msg(out[j]) = Msg(out[i]) \/ out[j] \in strays \/ out[k] \in strays

----------------------------------------------------------------------------
(* The view: states that differ only in what no later step can tell apart are one state. A time counts by its age, up  *)
(* to the longest one that a rule compares, and what a bus sent long ago counts while another bus still has it.        *)

AgeUpTo(t, max) == Min(now - t, max + 1)
FreeAge(t, max) == Min(Free(now) - t, max + 1)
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
         IF waits THEN AgeUpTo(b.moved, Window * Max(StuckWindows, BusyWindows)) ELSE 0,
         IF b.part \in {"Full", "Trial"} THEN 0 ELSE AgeUpTo(b.outSince, Window * RetryWindows),
         IF waits \/ b.sent < b.last THEN AgeUpTo(b.looked, Window) ELSE 0,
         IF b.passed # <<>> /\ Matters(i, b.passed[Len(b.passed)].number)
         THEN [k \in DOMAIN b.passed |-> <<b.passed[k].number, AgeUpTo(b.passed[k].at, Window)>>] ELSE <<>> >>

\* The oldest frame that the receiver has not taken. It knows no frame that is two windows older.
Unread == {now} \cup {slot[b].at : b \in {b \in Bus : slot[b].n # 0}} \cup {rxq[b][1].at : b \in {b \in Bus : rxq[b] # <<>>}}
RECURSIVE Forgotten(_, _)
Forgotten(k, to) == IF k < Len(ring) /\ to - Free(ring[k + 1].at) > Known THEN Forgotten(k + 1, to) ELSE k

View ==
  << script, newest, lookSet, mustLook, turn, pc, out, left, missed, strays, excused, overloaded, phase, brought,
     [i \in Bus |-> IF drv[i].offs = 1 THEN drv[i] ELSE [drv[i] EXCEPT !.unsent = -1]],
     [i \in Bus |-> ViewOfTx(i)],
     <<cur.n, cur.open, cur.taken, IF cur.n = 0 THEN 0 ELSE AgeUpTo(cur.start, SendTimeout)>>,
     [i \in Bus |-> [k \in DOMAIN rxq[i] |-> <<rxq[i][k].n, now - rxq[i][k].at>>]],
     [i \in Bus |-> IF slot[i].n = 0 THEN <<0, 0>> ELSE <<slot[i].n, now - slot[i].at>>],
     LET gone == Forgotten(0, Free(MinOf(Unread)))
     IN  [k \in 1..(Len(ring) - gone) |->
            <<ring[k + gone].n, AgeUpTo(ring[k + gone].at, FrameAge), ring[k + gone].buses>>],
     FreeAge(lastCame, FrameAge), FreeAge(readTo, FrameAge),
     IF BlockLen = 0 THEN 0 ELSE Min(now - BlockAt, FrameAge + BlockLen + 1) >>
=============================================================================
