---- MODULE ReplyDelivery ----
EXTENDS Naturals, FiniteSets

CONSTANT Mutation
VARIABLES phase, cursor, generation, attempts, uncertain, valid, ids, accepted, reissueSafe, reviewSafe
vars == <<phase, cursor, generation, attempts, uncertain, valid, ids, accepted, reissueSafe, reviewSafe>>

Init ==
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

FailedAtLimit ==
    /\ phase = "inflight" /\ generation = 2
    /\ phase' = IF Mutation = "RetryFailedId" THEN "due" ELSE "dead"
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
    /\ phase' = IF uncertain /\ Mutation # "FallbackOnUnknown" THEN "due" ELSE "fallback"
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
    /\ phase' = IF cursor = 1 THEN "accepted" ELSE "due"
    /\ valid' = (phase = "inflight") /\ uncertain' = FALSE
    /\ cursor' = (IF Mutation = "SkipFirstChunk" THEN cursor + 2 ELSE cursor + 1) /\ generation' = 0
    /\ accepted' = accepted \cup {cursor}
    /\ ids' = ids \cup {<<cursor,generation>>}
    /\ UNCHANGED <<attempts, reissueSafe, reviewSafe>>

Horizon ==
    /\ phase = "due"
    /\ phase' = IF uncertain THEN "review" ELSE IF Mutation = "RefreshExpired" THEN "fallback" ELSE "dead"
    /\ reviewSafe' = (phase' # "fallback")
    /\ UNCHANGED <<cursor, generation, attempts, valid, ids, uncertain, accepted, reissueSafe>>

Next == Claim \/ LoseAck \/ FailedBeforeHandoff \/ FailedAtLimit \/ Mismatch \/ Rejected \/ Expire \/ Recover \/ Accepted \/ Horizon
StableRetryId == uncertain => <<cursor,generation>> \in ids
NoUnprovenReissue == reissueSafe
NoFallbackOnUnknown == reviewSafe
LiveCursor == valid
ContiguousCursor == cursor = Cardinality(accepted) /\ (phase = "accepted" => accepted = {0,1})
====
