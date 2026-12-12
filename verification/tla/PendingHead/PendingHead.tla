---- MODULE PendingHead ----
EXTENDS Naturals

CONSTANTS MaxGeneration, Mutation
VARIABLES head, followup, generation, issued, claimsForQuestion, authorizedWrite, command
vars == <<head, followup, generation, issued, claimsForQuestion, authorizedWrite, command>>

Init ==
    /\ \E engine \in {"postgres", "sqlite"} :
        head = [engine |-> engine, owned |-> FALSE, status |-> "queued", token |-> 0, marker |-> 0, live |-> FALSE,
                question |-> 1, attempts |-> 0, cooling |-> FALSE]
    /\ followup = "absent"
    /\ generation = 0
    /\ issued = {}
    /\ claimsForQuestion = 0
    /\ authorizedWrite = TRUE
    /\ command = [locked |-> 0, usedLiveLease |-> TRUE]

Waiting == head.status = "queued" \/ (head.status = "claimed" /\ head.marker = head.token)
Running == head.status = "claimed" /\ head.marker # head.token
Active == Waiting \/ Running
Due == Active /\ ~head.live
TokenMatches(t) == head.status = "claimed" /\ head.token = t
CurrentHandle(t) == claimsForQuestion > 0 /\ t = generation
HasScope == head.engine = "postgres" \/ head.owned
MayRelease == head.engine = "postgres" \/ (head.owned /\ head.live)

EnqueueFollowup ==
    /\ followup = "absent" /\ ~Waiting
    /\ followup' = "queued"
    /\ UNCHANGED <<head, generation, issued, claimsForQuestion, authorizedWrite, command>>

ClaimHead ==
    /\ command.locked = 0 /\ Active /\ Due /\ generation < MaxGeneration
    /\ generation' = generation + 1
    /\ head' = [head EXCEPT !.owned = (head.engine = "sqlite"), !.status = "claimed", !.token = generation', !.marker = 0, !.cooling = FALSE,
                    !.live = TRUE, !.attempts = IF Mutation # "CarryAttempts" /\ head.marker # 0 /\ head.marker = head.token
                                               THEN 1 ELSE @ + 1]
    /\ issued' = issued \cup {generation'}
    /\ claimsForQuestion' = claimsForQuestion + 1
    /\ UNCHANGED <<followup, authorizedWrite, command>>

ClaimFollowup ==
    /\ followup = "queued" /\ (~Active \/ (Mutation = "SkipHead" /\ ~Due))
    /\ followup' = "claimed"
    /\ UNCHANGED <<head, generation, issued, claimsForQuestion, authorizedWrite, command>>

LeaseExpires ==
    /\ head.status = "claimed" /\ head.live
    /\ head' = [head EXCEPT !.live = FALSE]
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion, authorizedWrite, command>>

ReleaseClaim(t) ==
    /\ command.locked = 0 /\ TokenMatches(t) /\ (MayRelease \/ Mutation = "ExpiredRelease")
    /\ head' = [head EXCEPT !.owned = FALSE, !.live = TRUE]
    /\ authorizedWrite' = (CurrentHandle(t) /\ (head.engine # "sqlite" \/ (head.live /\ head.owned)))
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion, command>>

WaitForCooldown(t) ==
    /\ command.locked = 0 /\ head.engine = "sqlite" /\ TokenMatches(t) /\ MayRelease
    /\ head' = [head EXCEPT !.owned = FALSE, !.cooling = TRUE, !.marker = IF Mutation = "ChargeCooldown" THEN 0 ELSE t]
    /\ claimsForQuestion' = 0
    /\ authorizedWrite' = CurrentHandle(t)
    /\ UNCHANGED <<followup, generation, issued, command>>

DeadLetterClaim(t) ==
    /\ command.locked = 0 /\ (TokenMatches(t) \/ (Mutation = "StaleToken" /\ head.status = "claimed")) /\ MayRelease
    /\ head' = [head EXCEPT !.owned = FALSE, !.status = "dead", !.live = FALSE, !.token = 0]
    /\ authorizedWrite' = (CurrentHandle(t) /\ (head.engine # "sqlite" \/ (head.live /\ head.owned)))
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion, command>>

LockCommandPendingSource(t) ==
    /\ command.locked = 0 /\ TokenMatches(t) /\ HasScope /\ head.live
    /\ command' = [command EXCEPT !.locked = t]
    /\ UNCHANGED <<head, followup, generation, issued, claimsForQuestion, authorizedWrite>>

RollbackCommand ==
    /\ command.locked # 0
    /\ command' = [command EXCEPT !.locked = 0]
    /\ UNCHANGED <<head, followup, generation, issued, claimsForQuestion, authorizedWrite>>

ContinueCommandPendingSource(t) ==
    /\ command.locked = t /\ TokenMatches(t) /\ HasScope /\ head.live
    /\ head.question = 1 /\ generation < MaxGeneration
    /\ generation' = generation + 1
    /\ head' = [head EXCEPT !.owned = FALSE, !.token = generation', !.marker = IF Mutation = "MissingMarker" THEN 0 ELSE generation', !.live = FALSE,
                    !.attempts = 1, !.question = 2]
    /\ claimsForQuestion' = 0
    /\ authorizedWrite' = CurrentHandle(t)
    /\ command' = [locked |-> 0, usedLiveLease |-> head.live]
    /\ UNCHANGED <<followup, issued>>

SettleCommandPendingSource(t) ==
    /\ command.locked = t /\ TokenMatches(t) /\ HasScope /\ (head.live \/ Mutation = "ExpiredCommit")
    /\ head' = [head EXCEPT !.owned = FALSE, !.status = "deleted", !.live = FALSE, !.token = 0]
    /\ authorizedWrite' = CurrentHandle(t)
    /\ command' = [locked |-> 0, usedLiveLease |-> head.live]
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion>>

Next == EnqueueFollowup \/ ClaimHead \/ ClaimFollowup \/ LeaseExpires \/ RollbackCommand
        \/ (\E t \in issued : ReleaseClaim(t))
        \/ (\E t \in issued : WaitForCooldown(t))
        \/ (\E t \in issued : DeadLetterClaim(t))
        \/ (\E t \in issued : LockCommandPendingSource(t))
        \/ (\E t \in issued : ContinueCommandPendingSource(t))
        \/ (\E t \in issued : SettleCommandPendingSource(t))

StrictFIFO == followup # "claimed" \/ head.status \in {"deleted", "dead"}
TokenFencedWrites == authorizedWrite
LiveCommandSettlement == command.usedLiveLease
QuestionAttemptBudget == Running => head.attempts = claimsForQuestion
ContinuationReady ==
    head.question = 2 /\ claimsForQuestion = 0 =>
        /\ head.status = "claimed" /\ head.marker = head.token
        /\ IF head.cooling THEN head.token \in issued ELSE head.token \notin issued /\ ~head.live
====
