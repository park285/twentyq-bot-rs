---- MODULE DecisionRecovery ----
EXTENDS Naturals, FiniteSets

CONSTANT Mutation
VARIABLES phase, owner, live, marker, calls, response, awarded, replies, valid
vars == <<phase, owner, live, marker, calls, response, awarded, replies, valid>>

Init ==
    /\ phase = "due" /\ owner = 0 /\ live = FALSE /\ marker = FALSE
    /\ calls = {} /\ response = "none" /\ awarded = FALSE /\ replies = 0 /\ valid = TRUE

Claim ==
    /\ phase = "due" /\ owner < 3
    /\ owner' = owner + 1 /\ live' = TRUE
    /\ phase' = IF marker /\ Mutation # "ReplayUnknown" THEN "review" ELSE "claimed"
    /\ replies' = IF phase' = "review" /\ Mutation = "ReplyOnReview" THEN 1 ELSE replies
    /\ UNCHANGED <<marker, calls, response, awarded, valid>>

Reserve ==
    /\ phase = "claimed" /\ live
    /\ marker' = (Mutation # "ForgetReservation")
    /\ phase' = "reserved"
    /\ UNCHANGED <<owner, live, calls, response, awarded, replies, valid>>

Invoke ==
    /\ phase = "reserved" /\ live
    /\ calls' = calls \cup {owner}
    /\ phase' = "waiting"
    /\ UNCHANGED <<owner, live, marker, response, awarded, replies, valid>>

Return ==
    /\ phase = "waiting"
    /\ phase' = "result"
    /\ response' \in {"accept","reject","abstain","blocked","timeout"}
    /\ UNCHANGED <<owner, live, marker, calls, awarded, replies, valid>>

Expire ==
    /\ live /\ phase \in {"claimed","reserved","waiting","result"}
    /\ live' = FALSE
    /\ UNCHANGED <<phase, owner, marker, calls, response, awarded, replies, valid>>

Recover ==
    /\ ~live /\ phase \in {"claimed","reserved","waiting","result"}
    /\ phase' = "due" /\ response' = "none"
    /\ UNCHANGED <<owner, live, marker, calls, awarded, replies, valid>>

Settle ==
    /\ phase = "result" /\ (live \/ Mutation = "StaleCommit")
    /\ phase' = "done" /\ live' = FALSE /\ valid' = live
    /\ awarded' = (response = "accept" \/ (response = "abstain" /\ Mutation = "RewardAbstention"))
    /\ replies' = replies + 1
    /\ UNCHANGED <<owner, marker, calls, response>>

Next == Claim \/ Reserve \/ Invoke \/ Return \/ Expire \/ Recover \/ Settle
AtMostOneDecision == Cardinality(calls) <= 1
DecisionReserved == calls # {} => marker
LiveSettlement == valid
OnlyVerifiedWin == awarded => response = "accept" /\ replies = 1
NoEffectOnReview == phase = "review" => ~awarded /\ replies = 0
====
