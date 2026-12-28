---- MODULE ReplyDelivery ----
EXTENDS Naturals, FiniteSets

CONSTANT Mutation
VARIABLES phase, cursor, generation, attempts, uncertain, valid, ids, accepted, reissueSafe, reviewSafe, notice, replay, history, nextSent, conflict, reviewedAt
delivery == <<phase, cursor, generation, attempts, uncertain, valid, ids, accepted, reissueSafe, reviewSafe, notice, replay>>
vars == <<delivery, history, nextSent, conflict, reviewedAt>>

Init ==
    /\ reviewedAt = {}
    /\ history = [source |-> "fresh", eligible |-> FALSE] /\ nextSent = FALSE /\ conflict = FALSE
    /\ notice \in {"reply", "short", "long"} /\ replay = [kind |-> "none", duplicate |-> FALSE, before |-> 0, after |-> 0]
    /\ phase = "due" /\ cursor = 0 /\ generation = 0 /\ attempts = 0
    /\ uncertain = FALSE /\ valid = TRUE /\ ids = {} /\ accepted = {} /\ reissueSafe = TRUE /\ reviewSafe = TRUE

Claim ==
    /\ phase = "due" /\ attempts < 5
    /\ phase' = "inflight" /\ attempts' = attempts + 1
    /\ UNCHANGED <<cursor, generation, uncertain, valid, ids, accepted, reissueSafe, reviewSafe>>

LoseAck ==
    /\ phase = "inflight"
    /\ phase' = "due" /\ uncertain' = TRUE
    /\ ids' = ids \cup {<<cursor,generation>>}
    /\ generation' = IF Mutation = "NewIdOnTimeout" THEN generation + 1 ELSE generation
    /\ reissueSafe' = (generation' = generation)
    /\ UNCHANGED <<cursor, attempts, valid, accepted, reviewSafe>>

FailedBeforeHandoff ==
    /\ phase = "inflight" /\ generation < 2
    /\ phase' = "due" /\ uncertain' = FALSE
    /\ generation' = generation + 1
    /\ reissueSafe' = TRUE
    /\ UNCHANGED <<cursor, attempts, valid, ids, accepted, reviewSafe>>

TerminalFailure ==
    /\ phase = "inflight"
    /\ \E reason \in {"room_not_joined", "failed"} :
        /\ reason = "room_not_joined" \/ generation = 2
        /\ phase' = IF (reason = "failed" /\ Mutation = "RetryFailedId")
                       \/ (reason = "room_not_joined" /\ Mutation = "RetryAbsentRoom")
                    THEN "due" ELSE "dead"
    /\ uncertain' = FALSE
    /\ reissueSafe' = (phase' = "dead")
    /\ UNCHANGED <<cursor, generation, attempts, valid, ids, accepted, reviewSafe>>

Mismatch ==
    /\ phase = "inflight"
    /\ phase' = IF uncertain THEN IF Mutation = "FallbackOnMismatch" THEN "fallback" ELSE "review" ELSE "conflict"
    /\ reviewSafe' = (phase' # "fallback")
    /\ UNCHANGED <<cursor, generation, attempts, valid, ids, uncertain, accepted, reissueSafe>>

Rejected ==
    /\ phase = "inflight"
    /\ phase' = IF uncertain /\ Mutation # "FallbackOnUnknown" THEN "due" ELSE IF notice # "reply" THEN "dead" ELSE "fallback"
    /\ reviewSafe' = (phase' # "fallback" \/ ~uncertain)
    /\ UNCHANGED <<cursor, generation, attempts, valid, ids, uncertain, accepted, reissueSafe>>

Expire ==
    /\ phase = "inflight"
    /\ phase' = "expired"
    /\ UNCHANGED <<cursor, generation, attempts, valid, ids, accepted, uncertain, reissueSafe, reviewSafe>>

Recover ==
    /\ phase = "expired"
    /\ phase' = "due" /\ uncertain' = TRUE
    /\ ids' = ids \cup {<<cursor,generation>>}
    /\ generation' = IF Mutation = "ChangeIdOnRecovery" THEN generation + 1 ELSE generation
    /\ UNCHANGED <<cursor, attempts, valid, accepted, reissueSafe, reviewSafe>>

Accepted ==
    /\ phase = "inflight" \/ (phase = "expired" /\ Mutation = "AdvanceExpired")
    /\ phase' = IF notice = "short" \/ cursor = 1 THEN "accepted" ELSE "due"
    /\ valid' = (phase = "inflight") /\ uncertain' = FALSE
    /\ cursor' = (IF Mutation = "SkipFirstChunk" THEN cursor + 2 ELSE cursor + 1)
    /\ generation' = IF phase' = "accepted" THEN generation ELSE 0
    /\ accepted' = accepted \cup {cursor}
    /\ ids' = ids \cup {<<cursor,generation>>}
    /\ attempts' = IF phase' = "accepted" \/ Mutation = "CarryChunkAttempts" THEN attempts ELSE 0
    /\ UNCHANGED <<reissueSafe, reviewSafe>>

Horizon ==
    /\ phase = "due"
    /\ phase' = IF uncertain THEN "review" ELSE IF Mutation = "RefreshExpired" THEN "fallback" ELSE "dead"
    /\ reviewSafe' = (phase' # "fallback")
    /\ UNCHANGED <<cursor, generation, attempts, valid, ids, uncertain, accepted, reissueSafe>>

Readmit ==
    /\ notice # "reply" /\ (generation > 0 \/ cursor > 0) /\ replay.kind = "none"
    /\ \E k \in {"matching", "published", "foreign", "changed", "otherPhase"} :
        LET stored == IF phase = "accepted" THEN cursor - 1 ELSE cursor
            requested == IF Mutation = "ReadmitFromZero" THEN 0
                         ELSE IF phase = "accepted" /\ Mutation # "AdvanceAcceptedId" THEN cursor - 1 ELSE cursor
            known == (k # "foreign" /\ requested = stored) \/ Mutation = "TrustForeignId"
            equal == (k # "changed" /\ (k # "published" \/ Mutation # "RejectPublished")) \/ Mutation = "IgnoreNoticeHash"
            eligible == phase # "review" \/ Mutation = "ReuseReviewedNotice"
            duplicate == known /\ equal /\ eligible /\ k # "otherPhase" /\ (generation = 0 \/ Mutation # "RejectReissue")
        IN /\ generation' = IF duplicate /\ Mutation = "ResetReissuedId" THEN 0 ELSE generation
           /\ replay' = [kind |-> IF phase = "review" THEN "review" ELSE k, duplicate |-> duplicate, before |-> generation, after |-> generation']
    /\ UNCHANGED <<phase, cursor, attempts, uncertain, valid, ids, accepted, reissueSafe, reviewSafe, notice>>

Restore ==
    /\ attempts = 0 /\ cursor = 0 /\ phase = "due" /\ history.source = "fresh"
    /\ \E state \in {"retryable","uncertain","pending","short","unconfirmed","missingTime",
                     "overflow","lateTime","invalidBody","limit"} :
        LET count == CASE state = "short" -> 0
                       [] state = "uncertain" -> 2
                       [] OTHER -> 1
            timed == state \notin {"missingTime","overflow","lateTime"}
            sent == state \in {"uncertain","unconfirmed"}
            proven == timed /\ state \notin {"pending","invalidBody","limit"}
                      /\ count >= 1 /\ (~sent \/ count > 1)
            eligible == (proven /\ Mutation # "RejectEvidence") \/ Mutation = "SkipEvidence"
        IN /\ history' = [source |-> state, eligible |-> eligible]
           /\ generation' = 1 /\ attempts' = count
           /\ phase' = IF eligible THEN "due" ELSE "review"
           /\ uncertain' = (sent /\ eligible)
           /\ ids' = IF uncertain' THEN {<<0,1>>} ELSE {}
    /\ UNCHANGED <<cursor, valid, accepted, reissueSafe, reviewSafe, notice, replay, nextSent, conflict>>

Blocked == phase \in {"due","inflight","expired"}
FollowingReply ==
    /\ notice = "reply" /\ ~nextSent /\ (~Blocked \/ Mutation = "OvertakeFirst")
    /\ nextSent' = TRUE
    /\ UNCHANGED <<delivery, history, conflict>>

ConflictingFallback ==
    /\ notice = "reply" /\ phase = "inflight" /\ ~uncertain
    /\ phase' = IF Mutation = "AbortFallback" THEN "inflight" ELSE "review"
    /\ conflict' = TRUE
    /\ UNCHANGED <<cursor, generation, attempts, uncertain, valid, ids, accepted, reissueSafe, reviewSafe, notice, replay, history, nextSent>>

ReviewInlineImage ==
    /\ phase = "due" /\ notice = "reply" /\ cursor = 0
    /\ phase' = "review" /\ reviewedAt' = {attempts}
    /\ attempts' = IF Mutation = "ChargeInlineImage" THEN attempts + 1 ELSE attempts
    /\ UNCHANGED <<cursor, generation, uncertain, valid, ids, accepted, reissueSafe, reviewSafe, notice, replay, history, nextSent, conflict>>

DeliveryStep == Claim \/ LoseAck \/ FailedBeforeHandoff \/ TerminalFailure \/ Mismatch \/ Rejected \/ Expire \/ Recover \/ Accepted \/ Horizon
StandardStep == Restore \/ FollowingReply \/ ConflictingFallback
        \/ ((Readmit \/ (DeliveryStep /\ UNCHANGED <<notice, replay>>)) /\ UNCHANGED <<history, nextSent, conflict>>)
Next == ReviewInlineImage \/ (StandardStep /\ UNCHANGED reviewedAt)
ReviewPreservesAttempts == reviewedAt # {} => phase = "review" /\ reviewedAt = {attempts}
VerifiedHistory ==
    /\ history.eligible = (history.source \in {"retryable","uncertain"})
    /\ (history.source # "fresh" /\ ~history.eligible => phase = "review")
ChunkBudget == phase = "due" /\ cursor = 1 /\ generation = 0 /\ ~uncertain => attempts = 0
NoOvertaking == nextSent => ~Blocked
FallbackIsolation == conflict => phase = "review"
NoticeIdentity == replay.duplicate = (replay.kind \in {"matching", "published"})
NoticeGeneration == replay.before = replay.after
StableRetryId == uncertain => <<cursor,generation>> \in ids
NoUnprovenReissue == reissueSafe
NoFallbackOnUnknown == reviewSafe
LiveCursor == valid
ContiguousCursor == cursor = Cardinality(accepted) /\ (phase = "accepted" => accepted = (IF notice = "short" THEN {0} ELSE {0,1}))
====
