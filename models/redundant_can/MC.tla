--------------------------------- MODULE MC ---------------------------------
\* What the sender sends in the configurations of RedundantCan. A frame is <<priority, message>>.
EXTENDS RedundantCan

\* `count` messages of one priority, one frame each
Stream(count) == [n \in 1..count |-> <<1, n>>]

Stream1 == {Stream(1)}
Stream2 == {Stream(2)}
Stream3 == {Stream(3)}
Stream4 == {Stream(4)}
\* one more than the counts, so that a count comes again
StreamWrap == {Stream(Counts + 1)}

\* A frame, a split message of two frames in another priority, and one or two more of the first priority
Split4 == {<< <<1, 1>>, <<2, 2>>, <<2, 2>>, <<1, 3>> >>}
\* The split message comes last, behind frames of another priority: the order of the test of eb4976844
SplitLast == {<< <<1, 1>>, <<2, 2>>, <<1, 3>>, <<1, 3>> >>}
Both4 == Split4 \cup SplitLast
\* The same with two frames of the other priority before it, so that the second one follows the first
SplitLast5 == {<< <<1, 1>>, <<2, 2>>, <<2, 3>>, <<1, 4>>, <<1, 4>> >>}
=============================================================================
