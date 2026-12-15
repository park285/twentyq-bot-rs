---- MODULE PendingHead ----
EXTENDS Naturals

CONSTANTS MaxGeneration, Mutation
VARIABLES head, followup, generation, issued, claimsForQuestion, authorizedWrite, command, inboxLive
vars == <<head, followup, generation, issued, claimsForQuestion, authorizedWrite, command, inboxLive>>

Init ==
    /\ inboxLive = FALSE
    /\ head = [bad |-> FALSE, owned |-> FALSE, status |-> "queued", token |-> 0, marker |-> 0, live |-> FALSE,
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
Ready == Due /\ (~inboxLive \/ Mutation = "OfferBusyScope") /\ (~head.bad \/ Mutation = "OfferInvalid")
TokenMatches(t) == head.status = "claimed" /\ head.token = t
CurrentHandle(t) == claimsForQuestion > 0 /\ t = generation
MayRelease == head.owned /\ head.live

EnqueueFollowup ==
    /\ followup = "absent" /\ ~Waiting
    /\ followup' = "queued"
    /\ UNCHANGED <<head, generation, issued, claimsForQuestion, authorizedWrite, command>>

ClaimHead ==
    /\ command.locked = 0 /\ Active /\ Due /\ ~head.bad /\ generation < MaxGeneration
    /\ (~inboxLive \/ Mutation = "IgnoreScopeOwner")
    /\ generation' = generation + 1
    /\ head' = [head EXCEPT !.owned = TRUE, !.status = "claimed", !.token = generation', !.marker = 0, !.cooling = FALSE,
                    !.live = TRUE, !.attempts = IF Mutation # "CarryAttempts" /\ head.marker # 0 /\ head.marker = head.token
                                               THEN 1 ELSE @ + 1]
    /\ issued' = issued \cup {generation'}
    /\ claimsForQuestion' = claimsForQuestion + 1
    /\ UNCHANGED <<followup, authorizedWrite, command>>

ClaimFollowup ==
    /\ ~inboxLive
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
    /\ authorizedWrite' = (CurrentHandle(t) /\ head.live /\ head.owned)
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion, command>>

EndOnCooldown(t) ==
    /\ command.locked = t /\ TokenMatches(t) /\ MayRelease
    /\ head' = [head EXCEPT !.owned = FALSE, !.cooling = TRUE, !.live = FALSE,
                !.status = IF Mutation = "ChargeCooldown" THEN "claimed" ELSE "deleted"]
    /\ command' = [locked |-> 0, usedLiveLease |-> head.live]
    /\ authorizedWrite' = CurrentHandle(t)
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion>>

DeadLetterClaim(t) ==
    /\ command.locked = 0 /\ (TokenMatches(t) \/ (Mutation = "StaleToken" /\ head.status = "claimed")) /\ MayRelease
    /\ head' = [head EXCEPT !.owned = FALSE, !.status = "dead", !.live = FALSE, !.token = 0]
    /\ authorizedWrite' = (CurrentHandle(t) /\ head.live /\ head.owned)
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion, command>>

LockCommandPendingSource(t) ==
    /\ command.locked = 0 /\ TokenMatches(t) /\ head.owned /\ head.live
    /\ command' = [command EXCEPT !.locked = t]
    /\ UNCHANGED <<head, followup, generation, issued, claimsForQuestion, authorizedWrite>>

RollbackCommand ==
    /\ command.locked # 0
    /\ command' = [command EXCEPT !.locked = 0]
    /\ UNCHANGED <<head, followup, generation, issued, claimsForQuestion, authorizedWrite>>

ContinueCommandPendingSource(t) ==
    /\ command.locked = t /\ TokenMatches(t) /\ head.owned /\ head.live
    /\ head.question = 1 /\ generation < MaxGeneration
    /\ generation' = generation + 1
    /\ head' = [head EXCEPT !.owned = FALSE, !.token = generation', !.marker = IF Mutation = "MissingMarker" THEN 0 ELSE generation', !.live = FALSE,
                    !.attempts = 1, !.question = 2]
    /\ claimsForQuestion' = 0
    /\ authorizedWrite' = CurrentHandle(t)
    /\ command' = [locked |-> 0, usedLiveLease |-> head.live]
    /\ UNCHANGED <<followup, issued>>

SettleCommandPendingSource(t) ==
    /\ command.locked = t /\ TokenMatches(t) /\ head.owned /\ (head.live \/ Mutation = "ExpiredCommit")
    /\ head' = [head EXCEPT !.owned = FALSE, !.status = "deleted", !.live = FALSE, !.token = 0]
    /\ authorizedWrite' = CurrentHandle(t)
    /\ command' = [locked |-> 0, usedLiveLease |-> head.live]
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion>>

InboxLease ==
    /\ command.locked = 0 /\ ~(head.owned /\ head.live) /\ followup # "claimed"
    /\ inboxLive' = ~inboxLive
    /\ UNCHANGED <<head, followup, generation, issued, claimsForQuestion, authorizedWrite, command>>

CorruptScope ==
    /\ Active /\ ~head.bad /\ command.locked = 0
    /\ head' = [head EXCEPT !.bad = TRUE]
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion, authorizedWrite, command>>

IsolateScope ==
    /\ Active /\ head.bad /\ command.locked = 0
    /\ (Due \/ Mutation = "QuarantineLive")
    /\ head' = [head EXCEPT !.owned = FALSE, !.live = FALSE, !.status = "dead"]
    /\ authorizedWrite' = Due
    /\ UNCHANGED <<followup, generation, issued, claimsForQuestion, command>>

QueueStep == CorruptScope \/ IsolateScope \/ EnqueueFollowup \/ ClaimHead \/ ClaimFollowup \/ LeaseExpires \/ RollbackCommand
        \/ (\E t \in issued : ReleaseClaim(t))
        \/ (\E t \in issued : EndOnCooldown(t))
        \/ (\E t \in issued : DeadLetterClaim(t))
        \/ (\E t \in issued : LockCommandPendingSource(t))
        \/ (\E t \in issued : ContinueCommandPendingSource(t))
        \/ (\E t \in issued : SettleCommandPendingSource(t))

Next == InboxLease \/ (QueueStep /\ UNCHANGED inboxLive)
ScopeReadable == Ready => ~head.bad
ReadyExcludesOwnedScope == Ready => ~inboxLive
ExclusiveScopeOwner == inboxLive => ~(head.owned /\ head.live) /\ followup # "claimed"
StrictFIFO == followup # "claimed" \/ head.status \in {"deleted", "dead"}
TokenFencedWrites == authorizedWrite
LiveCommandSettlement == command.usedLiveLease
QuestionAttemptBudget == Running => head.attempts = claimsForQuestion
ContinuationReady ==
    head.question = 2 /\ claimsForQuestion = 0 /\ ~head.bad =>
        /\ head.status = "claimed" /\ head.marker = head.token
        /\ head.token \notin issued /\ ~head.live
CooldownEndsChain == head.cooling => ~Active
====
