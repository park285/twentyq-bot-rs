---- MODULE DecisionRecovery ----
EXTENDS Naturals, FiniteSets

CONSTANT Mutation
VARIABLES phase, owner, live, marker, calls, response, awarded, replies, valid, reviews, checkResult
vars == <<phase, owner, live, marker, calls, response, awarded, replies, valid, reviews, checkResult>>

Tentative == {"possibleWin", "possibleOther", "noCandidate"}
Active == {"claimed","reserved","waiting","result","checked","checking","unsettled"}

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
    /\ response' \in {"accept","reject","blocked","timeout"} \cup Tentative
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
    /\ checkResult' \in {"unanimous", "other", "conflict", "split", "notPlayable", "error"}
    /\ response' = CASE checkResult' = "unanimous" -> "accept"
                       [] checkResult' = "other" -> "reject"
                       [] checkResult' = "conflict" /\ Mutation = "IgnoreDisagreement" -> "accept"
                       [] checkResult' = "conflict" -> "reject"
                       [] checkResult' = "split" /\ Mutation = "RewardSplit" -> "accept"
                       [] checkResult' = "split" -> "reject"
                       [] checkResult' = "notPlayable" -> "blocked"
                       [] OTHER -> "error"
    /\ UNCHANGED <<owner, live, marker, calls, awarded, replies, valid, reviews>>

Expire ==
    /\ live /\ phase \in Active
    /\ live' = FALSE
    /\ UNCHANGED <<reviews, checkResult, phase, owner, marker, calls, response, awarded, replies, valid>>

Recover ==
    /\ ~live /\ phase \in Active
    /\ phase' = "due" /\ response' = "none"
    /\ UNCHANGED <<reviews, checkResult, owner, live, marker, calls, awarded, replies, valid>>

AttemptTimeout ==
    /\ live /\ marker /\ phase \in {"reserved","waiting","checked","checking"}
    /\ phase' = "review" /\ live' = FALSE
    /\ UNCHANGED <<owner, marker, calls, response, awarded, replies, valid, reviews, checkResult>>

SettlementRollback ==
    /\ phase = "result" /\ live /\ response \notin Tentative
    /\ phase' = "unsettled"
    /\ UNCHANGED <<owner, live, marker, calls, response, awarded, replies, valid, reviews, checkResult>>

RetrySettlement ==
    /\ phase = "unsettled" /\ live
    /\ phase' = "result"
    /\ UNCHANGED <<owner, live, marker, calls, response, awarded, replies, valid, reviews, checkResult>>

Settle ==
    /\ phase = "result"
    /\ (response \notin Tentative \/ Mutation = "SkipReview")
    /\ (live \/ Mutation = "StaleCommit")
    /\ phase' = "done" /\ live' = FALSE /\ valid' = live
    /\ awarded' = (response = "accept" \/ (response \in {"blocked","timeout","error"} /\ Mutation = "RewardAbstention"))
    /\ replies' = replies + 1
    /\ UNCHANGED <<reviews, checkResult, owner, marker, calls, response>>

Next == Claim \/ Reserve \/ Invoke \/ Return \/ ReviewLease \/ ReviewInvoke \/ ReviewReturn
        \/ Expire \/ Recover \/ Settle \/ AttemptTimeout \/ SettlementRollback \/ RetrySettlement
ReviewOnlyEligible == phase \in {"checked", "checking"} => marker /\ owner \in calls /\ response \in Tentative
AtMostOneReview == reviews <= 1
OnlyAgreedReview == reviews > 0 /\ checkResult = "conflict" => response # "accept"
OnlyUnanimousReviewWin == reviews > 0 /\ response = "accept" => checkResult = "unanimous"
NoUnreviewedSettlement == phase = "done" => response \notin Tentative
AtMostOneDecision == Cardinality(calls) <= 1
DecisionReserved == calls # {} => marker
LiveSettlement == valid
OnlyVerifiedWin == awarded => response = "accept" /\ replies = 1
NoEffectOnReview == phase = "review" => ~awarded /\ replies = 0
====
