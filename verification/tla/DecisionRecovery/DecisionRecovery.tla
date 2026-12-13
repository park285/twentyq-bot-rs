---- MODULE DecisionRecovery ----
EXTENDS Naturals, FiniteSets

CONSTANT Mutation
VARIABLES phase, owner, live, marker, calls, response, awarded, replies, valid, reviews, checkResult
vars == <<phase, owner, live, marker, calls, response, awarded, replies, valid, reviews, checkResult>>

Tentative == {"possibleWin", "possibleOther", "noCandidate"}
Active == {"claimed","reserved","waiting","result","checked","checking"}

Init ==
    /\ reviews = 0 /\ checkResult = "none"
    /\ phase = "due" /\ owner = 0 /\ live = FALSE /\ marker = FALSE
    /\ calls = {} /\ response = "none" /\ awarded = FALSE /\ replies = 0 /\ valid = TRUE

Claim ==
    /\ phase = "due" /\ owner < 3
    /\ owner' = owner + 1 /\ live' = TRUE
    /\ phase' = IF marker /\ Mutation # "ReplayUnknown" THEN "review" ELSE "claimed"
    /\ replies' = IF phase' = "review" /\ Mutation = "ReplyOnReview" THEN 1 ELSE replies
    /\ UNCHANGED <<reviews, checkResult, marker, calls, response, awarded, valid>>

Reserve ==
    /\ phase = "claimed" /\ live
    /\ marker' = (Mutation # "ForgetReservation")
    /\ phase' = "reserved"
    /\ UNCHANGED <<reviews, checkResult, owner, live, calls, response, awarded, replies, valid>>

Invoke ==
    /\ phase = "reserved" /\ live
    /\ calls' = calls \cup {owner}
    /\ phase' = "waiting"
    /\ UNCHANGED <<reviews, checkResult, owner, live, marker, response, awarded, replies, valid>>

Return ==
    /\ phase = "waiting"
    /\ phase' = "result"
    /\ response' \in {"accept","reject","abstain","blocked","timeout"} \cup Tentative
    /\ UNCHANGED <<reviews, checkResult, owner, live, marker, calls, awarded, replies, valid>>

ReviewLease ==
    /\ live /\ marker /\ phase = "result"
    /\ response \in Tentative \/ (Mutation = "ReviewBlocked" /\ response = "blocked")
    /\ phase' = "checked"
    /\ UNCHANGED <<owner, live, marker, calls, response, awarded, replies, valid, reviews, checkResult>>

ReviewInvoke ==
    /\ phase = "checked" \/ (Mutation = "RepeatReview" /\ phase = "checking")
    /\ phase' = "checking" /\ reviews' = reviews + 1
    /\ UNCHANGED <<owner, live, marker, calls, response, awarded, replies, valid, checkResult>>

ReviewReturn ==
    /\ phase = "checking"
    /\ phase' = "result"
    /\ checkResult' \in {"unanimous", "other", "conflict", "split", "notPlayable", "abstain", "error"}
    /\ response' = CASE checkResult' = "unanimous" -> "accept"
                       [] checkResult' = "other" -> "reject"
                       [] checkResult' = "conflict" /\ Mutation = "IgnoreDisagreement" -> "reject"
                       [] checkResult' = "split" /\ Mutation = "RewardSplit" -> "accept"
                       [] OTHER -> "abstain"
    /\ UNCHANGED <<owner, live, marker, calls, awarded, replies, valid, reviews>>

Expire ==
    /\ live /\ phase \in Active
    /\ live' = FALSE
    /\ UNCHANGED <<reviews, checkResult, phase, owner, marker, calls, response, awarded, replies, valid>>

Recover ==
    /\ ~live /\ phase \in Active
    /\ phase' = "due" /\ response' = "none"
    /\ UNCHANGED <<reviews, checkResult, owner, live, marker, calls, awarded, replies, valid>>

Settle ==
    /\ phase = "result" /\ (live \/ Mutation = "StaleCommit")
    /\ phase' = "done" /\ live' = FALSE /\ valid' = live
    /\ awarded' = (response = "accept" \/ (response = "abstain" /\ Mutation = "RewardAbstention"))
    /\ replies' = replies + 1
    /\ UNCHANGED <<reviews, checkResult, owner, marker, calls, response>>

Next == Claim \/ Reserve \/ Invoke \/ Return \/ ReviewLease \/ ReviewInvoke \/ ReviewReturn
        \/ Expire \/ Recover \/ Settle
ReviewOnlyEligible == phase \in {"checked", "checking"} => marker /\ owner \in calls /\ response \in Tentative
AtMostOneReview == reviews <= 1
OnlyAgreedReview == reviews > 0 /\ response \in {"accept","reject"} => checkResult \in {"unanimous","other"}
OnlyUnanimousReviewWin == reviews > 0 /\ response = "accept" => checkResult = "unanimous"
AtMostOneDecision == Cardinality(calls) <= 1
DecisionReserved == calls # {} => marker
LiveSettlement == valid
OnlyVerifiedWin == awarded => response = "accept" /\ replies = 1
NoEffectOnReview == phase = "review" => ~awarded /\ replies = 0
====
