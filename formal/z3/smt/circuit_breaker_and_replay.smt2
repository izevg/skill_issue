; Declarations and obligation definitions only for THM-CB-02, THM-CB-03, THM-SM-07, THM-SM-11.
; Circuit breaker modes: 0 = Closed, 1 = Open, 2 = HalfOpen.
; Trip origins: 0 = none, 1 = transport, 2 = auth.
; Outcome kinds: 0 = transport, 1 = transient_http, 2 = auth,
;                3 = non_tripping_exhausted, 4 = policy_reject, 5 = success.

(declare-datatype CbState
  ((mk-cb (mode Int) (fails Int) (open_until Int) (origin Int)
          (owner_has Bool) (owner_id Int) (lease_until Int) (epoch Int))))

(define-fun is_tripping ((kind Int)) Bool
  (or (= kind 0) (= kind 1) (= kind 2)))

(define-fun origin_of_kind ((kind Int)) Int
  (ite (= kind 2) 2 1))

; THM-CB-02: Closed-state failure transition (epoch-fenced).
(define-fun can_complete_closed ((s CbState) (start_epoch Int)) Bool
  (and (= (mode s) 0) (= (epoch s) start_epoch)))

(define-fun cb_fail_closed
  ((s CbState) (start_epoch Int) (kind Int) (now Int) (threshold Int) (cooldown Int)) CbState
  (ite (can_complete_closed s start_epoch)
       (let ((next_fails (+ (fails s) 1)))
         (ite (or (= kind 2) (>= next_fails threshold))
              (mk-cb 1 next_fails (+ now cooldown) (origin_of_kind kind) (owner_has s) (owner_id s) (lease_until s) (+ (epoch s) 1))
              (mk-cb 0 next_fails (open_until s) (origin s) (owner_has s) (owner_id s) (lease_until s) (epoch s))))
       s))

(define-fun obl_THM-CB-02 () Bool
  (forall ((fails0 Int) (open0 Int) (orig0 Int) (epoch0 Int) (start_epoch Int)
           (kind Int) (now Int) (threshold Int) (cooldown Int))
    (=> (and (<= 0 fails0) (<= 1 threshold) (< 0 cooldown) (<= 0 now)
             (is_tripping kind))
        (let ((s0 (mk-cb 0 fails0 open0 orig0 false 0 0 epoch0)))
          (let ((s1 (cb_fail_closed s0 start_epoch kind now threshold cooldown)))
            (and
              ; Stale closed completion with wrong epoch is fenced out.
              (=> (not (= start_epoch epoch0)) (= s1 s0))
              ; Current closed completion increments fails and opens at threshold or auth.
              (=> (= start_epoch epoch0)
                  (and
                    (= (fails s1) (+ fails0 1))
                    (=> (or (= kind 2) (>= (+ fails0 1) threshold))
                        (and (= (mode s1) 1)
                             (= (open_until s1) (+ now cooldown))
                             (= (origin s1) (origin_of_kind kind))
                             (= (epoch s1) (+ epoch0 1))))
                    (=> (and (not (= kind 2)) (< (+ fails0 1) threshold))
                        (= (mode s1) 0))))))))))

; THM-CB-03: Full claim, takeover, completion, policy rejection, and epoch fencing.
(define-fun can_claim ((s CbState) (now Int)) Bool
  (or
    (and (= (mode s) 1) (<= (open_until s) now))
    (and (= (mode s) 2) (< (lease_until s) now))))

(define-fun claim_probe ((s CbState) (req_owner Int) (now Int) (lease_ms Int)) CbState
  (ite (can_claim s now)
       (mk-cb 2 (fails s) (open_until s) (origin s) true req_owner (+ now lease_ms) (+ (epoch s) 1))
       s))

(define-fun can_complete_half_open
  ((s CbState) (comp_owner Int) (comp_epoch Int) (now Int)) Bool
  (and (= (mode s) 2)
       (owner_has s)
       (= comp_owner (owner_id s))
       (= comp_epoch (epoch s))
       (<= now (lease_until s))))

(define-fun complete_half_open
  ((s CbState) (comp_owner Int) (comp_epoch Int) (kind Int) (now Int) (cooldown Int)) CbState
  (ite (can_complete_half_open s comp_owner comp_epoch now)
       (ite (or (= kind 5) (= kind 3))
            (mk-cb 0 0 0 0 false 0 0 (+ (epoch s) 1))
       (ite (= kind 4)
            ; Local transport/privacy policy rejection keeps prior origin and fails, refreshes cooldown.
            (mk-cb 1 (fails s) (+ now cooldown) (origin s) false 0 0 (+ (epoch s) 1))
            (mk-cb 1 (+ (fails s) 1) (+ now cooldown) (origin_of_kind kind) false 0 0 (+ (epoch s) 1))))
       s))

(define-fun obl_THM-CB-03-CLAIM () Bool
  (forall ((s CbState) (owner Int) (now Int) (lease_ms Int))
    (=> (and (> lease_ms 0) (>= now 0))
        (let ((ready (or (and (= (mode s) 1) (>= now (open_until s)))
                         (and (= (mode s) 2) (> now (lease_until s)))))
              (claimed (claim_probe s owner now lease_ms)))
          (and
            (= claimed (ite ready
               (mk-cb 2 (fails s) (open_until s) (origin s) true owner (+ now lease_ms) (+ (epoch s) 1))
               s))
            (=> ready
                (= (complete_half_open claimed (owner_id s) (epoch s) 5 now lease_ms) claimed)))))))

(define-fun obl_THM-CB-03-HALF-OPEN () Bool
  (forall ((s CbState) (owner Int) (captured Int) (kind Int) (now Int) (cooldown Int))
    (=> (and (> cooldown 0) (>= now 0) (<= 0 kind) (<= kind 5))
        (let ((live (and (= (mode s) 2) (owner_has s) (= (owner_id s) owner)
                         (= (epoch s) captured) (>= (lease_until s) now)))
              (done (complete_half_open s owner captured kind now cooldown))
              (cleared (mk-cb 0 0 0 0 false 0 0 (+ (epoch s) 1)))
              (policy (mk-cb 1 (fails s) (+ now cooldown) (origin s) false 0 0 (+ (epoch s) 1)))
              (tripped (mk-cb 1 (+ (fails s) 1) (+ now cooldown) (ite (= kind 2) 2 1)
                              false 0 0 (+ (epoch s) 1))))
          (and (=> (not live) (= done s))
               (=> (and live (or (= kind 5) (= kind 3))) (= done cleared))
               (=> (and live (= kind 4)) (= done policy))
               (=> (and live (<= kind 2)) (= done tripped)))))))

(declare-datatype ClosedResult ((closed-result (health CbState) (publish Bool))))

(define-fun complete_closed
  ((s CbState) (captured Int) (kind Int) (now Int) (threshold Int) (cooldown Int)) ClosedResult
  (ite (can_complete_closed s captured)
       (closed-result
         (ite (is_tripping kind) (cb_fail_closed s captured kind now threshold cooldown)
              (ite (= kind 5)
                   (mk-cb (mode s) 0 (open_until s) (origin s) (owner_has s) (owner_id s)
                          (lease_until s) (epoch s))
                   s))
         (not (= kind 4)))
       (closed-result s false)))

(define-fun obl_THM-CB-03-CLOSED () Bool
  (forall ((s CbState) (captured Int) (kind Int) (now Int) (threshold Int) (cooldown Int))
    (=> (and (>= threshold 1) (> cooldown 0) (>= now 0) (<= 0 kind) (<= kind 5))
        (let ((current (and (= (mode s) 0) (= (epoch s) captured)))
              (done (complete_closed s captured kind now threshold cooldown))
              (opens (or (= kind 2) (>= (+ 1 (fails s)) threshold))))
          (and
            (= (publish done) (and current (not (= kind 4))))
            (=> (not current) (= (health done) s))
            (=> (and current (or (= kind 3) (= kind 4))) (= (health done) s))
            (=> (and current (= kind 5))
                (= (health done) (mk-cb 0 0 (open_until s) (origin s)
                                      (owner_has s) (owner_id s) (lease_until s) (epoch s))))
            (=> (and current (<= kind 2) opens)
                (= (health done) (mk-cb 1 (+ 1 (fails s)) (+ now cooldown) (ite (= kind 2) 2 1)
                                      (owner_has s) (owner_id s) (lease_until s) (+ 1 (epoch s)))))
            (=> (and current (<= kind 2) (not opens))
                (= (health done) (mk-cb 0 (+ 1 (fails s)) (open_until s) (origin s)
                                      (owner_has s) (owner_id s) (lease_until s) (epoch s)))))))))

; A committed receipt and application precede the separate local output attempt.
(declare-datatype ReplayState
  ((mk-rp (watermark Int) (receipt_present Bool) (retired Bool)
          (applied_count Int) (push_attempts Int))))

(define-fun max_int ((a Int) (b Int)) Int (ite (>= a b) a b))

(define-fun replay_admit ((s ReplayState) (event_ts Int) (now Int)) Bool
  (and (not (retired s)) (not (receipt_present s))
       (<= 0 event_ts) (<= event_ts (+ now 60000))
       (> event_ts (watermark s)) (> event_ts (- now 604800000))))

(define-fun replay_commit
  ((s ReplayState) (event_ts Int) (now Int) (pre_crash Bool) (guards_current Bool)) ReplayState
  (ite (and (replay_admit s event_ts now) (not pre_crash) guards_current)
       (mk-rp (watermark s) true (retired s) (+ (applied_count s) 1) (push_attempts s))
       s))

(define-fun post_commit_push
  ((before ReplayState) (committed ReplayState) (eligible Bool) (crash_before_output Bool)) ReplayState
  (ite (and (> (applied_count committed) (applied_count before)) eligible (not crash_before_output))
       (mk-rp (watermark committed) (receipt_present committed) (retired committed)
              (applied_count committed) (+ (push_attempts committed) 1))
       committed))

(define-fun replay_prune ((s ReplayState) (event_ts Int) (now Int)) ReplayState
  (let ((wm (max_int (watermark s) (- now 604800000))))
    (mk-rp wm (and (receipt_present s) (> event_ts wm)) (retired s)
           (applied_count s) (push_attempts s))))

(define-fun replay_retire ((s ReplayState)) ReplayState
  (mk-rp (watermark s) false true (applied_count s) (push_attempts s)))

(define-fun fresh_at ((event_ts Int) (now Int) (watermark Int)) Bool
  (and (>= event_ts 0) (> (+ event_ts 604800000) now)
       (<= event_ts (+ now 60000)) (> event_ts watermark)))

(define-fun committed_and_pushed ((s ReplayState) (attempts Int)) Bool
  (and (receipt_present s) (= (applied_count s) 1) (= (push_attempts s) attempts)))

(define-fun obl_THM-SM-07 () Bool
  (forall ((wm0 Int) (event_ts Int) (now1 Int) (now2 Int) (now3 Int)
           (pre1 Bool) (pre2 Bool) (crash1 Bool) (crash2 Bool)
           (eligible Bool) (prune Bool) (retire_now Bool) (guards1 Bool) (guards2 Bool))
    (=> (and (>= wm0 (- 1)) (>= now1 0) (>= now2 now1) (>= now3 now2))
        (let ((initial (mk-rp wm0 false false 0 0)))
          (let ((first_commit (replay_commit initial event_ts now1 pre1 guards1)))
            (let ((first (post_commit_push initial first_commit eligible crash1)))
              (let ((pruned (ite prune (replay_prune first event_ts now2) first)))
                (let ((before_retry (ite retire_now (replay_retire pruned) pruned))
                      (retry_wm (ite (and prune (> (- now2 604800000) wm0)) (- now2 604800000) wm0)))
                  (let ((retry_commit (replay_commit before_retry event_ts now3 pre2 guards2)))
                    (let ((retry (post_commit_push before_retry retry_commit eligible crash2)))
                      (and
                        (<= (applied_count retry) 1)
                        (<= (push_attempts retry) 1)
                        (<= (push_attempts retry) (applied_count retry))
                        (=> pre1 (= first initial))
                        (= (push_attempts first_commit) 0)
                        (= (push_attempts retry_commit) (push_attempts before_retry))
                        (=> (and (fresh_at event_ts now1 wm0) guards1 (not pre1))
                            (committed_and_pushed first (ite (and eligible (not crash1)) 1 0)))
                        (=> (and pre1 (fresh_at event_ts now3 retry_wm) (not retire_now)
                                 guards2 (not pre2) eligible (not crash2))
                            (committed_and_pushed retry 1))
                        (=> (and (fresh_at event_ts now1 wm0) guards1 (not pre1) crash1)
                            (and (committed_and_pushed first 0) (= (applied_count retry) 1)
                                 (= (push_attempts retry) 0)))
                        (=> (not (and (fresh_at event_ts now1 wm0) guards1)) (= first initial))
                        (=> retire_now (= retry before_retry)))))))))))))

; THM-SM-11: Current recommended binding suppression without re-ask or armed cooldown.
(define-fun push_allowed_recommended
  ((has_reask Bool) (reentry_armed Bool)
   (has_last_rec Bool) (turn_seq Int) (last_rec_turn Int) (cooldown_turns Int)) Bool
  (or has_reask
      (and reentry_armed
           has_last_rec
           (>= (- turn_seq last_rec_turn) cooldown_turns))))

(define-fun obl_THM-SM-11 () Bool
  (forall ((has_reask Bool) (reentry_armed Bool) (has_last_rec Bool)
           (turn_seq Int) (last_rec_turn Int) (cooldown_turns Int) (pinned Bool))
    (=> (and (<= 1 cooldown_turns)
             (not has_reask)
             (not (and reentry_armed has_last_rec
                       (>= (- turn_seq last_rec_turn) cooldown_turns))))
        (not (push_allowed_recommended has_reask reentry_armed has_last_rec
                                       turn_seq last_rec_turn cooldown_turns)))))
