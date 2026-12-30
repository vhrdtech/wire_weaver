--------------------------------- MODULE MC ---------------------------------
\* What the sender sends in the configurations of RedundantCan. A frame is <<priority, message>>.
EXTENDS RedundantCan

\* `count` messages of one priority, one frame each
Stream(count) == [n \in 1..count |-> <<1, n>>]

\* No ordinary frame, only stops and slots
NoFrames == {<<>>}
Stream1 == {Stream(1)}
Stream2 == {Stream(2)}
Stream3 == {Stream(3)}
\* one more than the counts, so that a count comes again
StreamWrap == {Stream(Counts + 1)}

\* A frame, a split message of two frames in another priority, and one or two more of the first priority
Split4 == {<< <<1, 1>>, <<2, 2>>, <<2, 2>>, <<1, 3>> >>}
\* The split message comes last, behind frames of another priority: the order of the test of eb4976844
SplitLast == {<< <<1, 1>>, <<2, 2>>, <<1, 3>>, <<1, 3>> >>}
Both4 == Split4 \cup SplitLast
\* A frame, then a split message of two frames in another priority
Split3 == {<< <<1, 1>>, <<2, 2>>, <<2, 2>> >>}

\* The slots of the sender in the block, ticks after it began
NoSlots    == <<>>
OneSlot    == <<1>>
TwoSlots   == <<1, 2>>
ThreeSlots == <<1, 2, 3>>
=============================================================================
