---- MODULE InboxHead ----
EXTENDS Naturals, FiniteSets

CONSTANTS MaxGeneration, Mutation
VARIABLES rows, scope, live, generation, issued, claims, command, authorizedWrite
vars == <<rows, scope, live, generation, issued, claims, command, authorizedWrite>>

Rows == 1..2
Idle == [row |-> 0, token |-> 0, usedLiveLease |-> TRUE]

Init ==
    /\ rows = [r \in Rows |-> [status |-> IF r = 1 THEN "pending" ELSE "absent",
                               due |-> TRUE, token |-> 0, attempts |-> 0]]
    /\ scope = 0
    /\ live = {}
    /\ generation = 0
    /\ issued = [r \in Rows |-> {}]
    /\ claims = [r \in Rows |-> 0]
    /\ command = Idle
    /\ authorizedWrite = TRUE

Active(r) == rows[r].status \in {"pending", "processing"}
Leased(r) == rows[r].status = "processing" /\ rows[r].token \in live
Prior(r) == \E p \in Rows : p < r /\ Active(p)
Free(r) == ~Leased(r) /\ scope \notin live
Offered(r) == Active(r) /\ rows[r].due /\ ~Prior(r) /\ (Free(r) \/ Mutation = "OfferBusyScope")
Claimable(r) ==
    /\ Active(r) /\ rows[r].due
    /\ (Free(r) \/ Mutation = "IgnoreScopeOwner")
    /\ (~Prior(r) \/ Mutation = "SkipHead")
Holds(r, t) == rows[r].status = "processing" /\ rows[r].token = t

Arrive ==
    /\ rows[2].status = "absent"
    /\ rows' = [rows EXCEPT ![2].status = "pending"]
    /\ UNCHANGED <<scope, live, generation, issued, claims, command, authorizedWrite>>

Claim(r) ==
    /\ command.row = 0 /\ Claimable(r) /\ generation < MaxGeneration
    /\ generation' = generation + 1
    /\ rows' = [rows EXCEPT ![r].status = "processing", ![r].token = generation', ![r].attempts = @ + 1]
    /\ scope' = generation'
    /\ live' = live \cup {generation'}
    /\ issued' = [issued EXCEPT ![r] = @ \cup {generation'}]
    /\ claims' = [claims EXCEPT ![r] = @ + 1]
    /\ UNCHANGED <<command, authorizedWrite>>

LeaseExpires(t) ==
    /\ t \in live
    /\ live' = live \ {t}
    /\ UNCHANGED <<rows, scope, generation, issued, claims, command, authorizedWrite>>

BackoffElapsed(r) ==
    /\ ~rows[r].due
    /\ rows' = [rows EXCEPT ![r].due = TRUE]
    /\ UNCHANGED <<scope, live, generation, issued, claims, command, authorizedWrite>>

Release(r, t) ==
    /\ command.row = 0 /\ Holds(r, t) /\ (t \in live \/ Mutation = "ExpiredRelease")
    /\ rows' = [rows EXCEPT ![r].status = "pending", ![r].due = FALSE, ![r].token = 0,
                           ![r].attempts = IF Mutation = "ForgetAttempts" THEN 0 ELSE @]
    /\ scope' = 0
    /\ live' = live \ {t}
    /\ authorizedWrite' = (t \in live)
    /\ UNCHANGED <<generation, issued, claims, command>>

Quarantine(r, t) ==
    /\ command.row = 0 /\ Leased(r) /\ (Holds(r, t) \/ Mutation = "StaleToken")
    /\ rows' = [rows EXCEPT ![r].status = "review", ![r].token = 0]
    /\ scope' = 0
    /\ live' = live \ {rows[r].token}
    /\ authorizedWrite' = Holds(r, t)
    /\ UNCHANGED <<generation, issued, claims, command>>

BeginSettlement(r, t) ==
    /\ command.row = 0 /\ Holds(r, t) /\ t \in live
    /\ command' = [command EXCEPT !.row = r, !.token = t]
    /\ UNCHANGED <<rows, scope, live, generation, issued, claims, authorizedWrite>>

RollbackSettlement ==
    /\ command.row # 0
    /\ command' = [command EXCEPT !.row = 0, !.token = 0]
    /\ UNCHANGED <<rows, scope, live, generation, issued, claims, authorizedWrite>>

Settle ==
    /\ command.row # 0 /\ Holds(command.row, command.token)
    /\ (command.token \in live \/ Mutation = "ExpiredCommit")
    /\ \E status \in {"completed", "review"} :
        rows' = [rows EXCEPT ![command.row].status = status, ![command.row].token = 0]
    /\ scope' = 0
    /\ live' = live \ {command.token}
    /\ command' = [row |-> 0, token |-> 0, usedLiveLease |-> command.token \in live]
    /\ UNCHANGED <<generation, issued, claims, authorizedWrite>>

Next ==
    \/ Arrive \/ RollbackSettlement \/ Settle
    \/ (\E t \in live : LeaseExpires(t))
    \/ (\E r \in Rows : Claim(r) \/ BackoffElapsed(r))
    \/ (\E r \in Rows : \E t \in issued[r] : Release(r, t) \/ Quarantine(r, t) \/ BeginSettlement(r, t))

StrictFIFO == \A r \in Rows : claims[r] > 0 => ~Prior(r)
TokenFencedWrites == authorizedWrite
LiveCommandSettlement == command.usedLiveLease
AttemptBudget == \A r \in Rows : rows[r].attempts = claims[r]
ReadyExcludesOwnedScope == \A r \in Rows : Offered(r) => live = {}
ExclusiveScopeOwner ==
    /\ Cardinality(live) <= 1
    /\ \A r \in Rows : Leased(r) => scope = rows[r].token
====
