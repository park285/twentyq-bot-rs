---- MODULE PendingAdmission ----
EXTENDS Naturals, FiniteSets

CONSTANT Mutation

Tx == 1..2
VARIABLES guard, phase, committed, user
vars == <<guard, phase, committed, user>>

Init ==
    /\ guard = 0
    /\ phase = [t \in Tx |-> "begin"]
    /\ committed = {}
    /\ user \in [Tx -> 1..2]

LockPendingQueueGuard(t) ==
    /\ phase[t] = "begin" /\ guard = 0
    /\ guard' = IF Mutation = "BypassGuard" THEN guard ELSE t
    /\ phase' = [phase EXCEPT ![t] = "guarded"]
    /\ UNCHANGED <<committed, user>>

EnqueuePendingMessage(t) ==
    /\ phase[t] = "guarded"
    /\ LET duplicate == \E id \in committed : user[id] = user[t]
           full == Cardinality(committed) >= 1
       IN phase' = [phase EXCEPT ![t] = IF duplicate \/ full THEN "rejected" ELSE "inserted"]
    /\ UNCHANGED <<guard, committed, user>>

CommitCommandPendingChange(t) ==
    /\ phase[t] = "inserted"
    /\ \A id \in committed : user[id] # user[t]
    /\ committed' = committed \cup {t}
    /\ phase' = [phase EXCEPT ![t] = "done"]
    /\ guard' = IF guard = t THEN 0 ELSE guard
    /\ UNCHANGED user

Rollback(t) ==
    /\ phase[t] \in {"guarded", "rejected", "inserted"}
    /\ phase' = [phase EXCEPT ![t] = "done"]
    /\ guard' = IF guard = t THEN 0 ELSE guard
    /\ UNCHANGED <<committed, user>>

Next == \E t \in Tx : LockPendingQueueGuard(t) \/ EnqueuePendingMessage(t)
                      \/ CommitCommandPendingChange(t) \/ Rollback(t)

AdmissionCapacity == Cardinality(committed) <= 1
====
