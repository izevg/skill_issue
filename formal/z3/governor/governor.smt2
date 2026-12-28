; Declarations and obligation definitions only for Shape B consensus theorems:
; THM-RG-01, THM-RG-02, THM-RG-03, THM-GOV-01-DEBIT, THM-GOV-01-CEILING, THM-GOV-02-CACHE.

(declare-datatype ReadFlags
  ((mk-read-flags
    (has_range Bool)
    (is_filtered Bool)
    (has_pipe Bool)
    (has_redirect Bool)
    (is_truncated Bool)
    (is_transformed Bool)
    (unverifiable Bool)
    (host_success Bool)
    (host_complete Bool))))

(declare-datatype BindingState
  ((mk-binding (present Bool) (suppressed Bool))))

(define-fun rg_full_candidate ((f ReadFlags)) Bool
  (and (not (has_range f))
       (not (is_filtered f))
       (not (has_pipe f))
       (not (has_redirect f))
       (not (is_truncated f))
       (not (is_transformed f))
       (not (unverifiable f))))

(define-fun rg_full_success_event ((f ReadFlags)) Bool
  (and (rg_full_candidate f) (host_success f) (host_complete f)))

(define-fun shared_delivery_fold ((b BindingState) (authorized Bool)) BindingState
  (ite authorized (mk-binding true true) b))

(define-fun rg_fold_read ((b BindingState) (f ReadFlags)) BindingState
  (shared_delivery_fold b (rg_full_success_event f)))

; THM-RG-01: Only complete verified successes emit an event or update the binding.
(define-fun obl_THM-RG-01 () Bool
  (forall ((b BindingState) (f ReadFlags))
    (let ((event (rg_full_success_event f))
          (b_next (rg_fold_read b f))
          (spec_allowed
            (and (not (or (has_range f) (is_filtered f) (has_pipe f) (has_redirect f)
                          (is_truncated f) (is_transformed f) (unverifiable f)))
                 (host_success f) (host_complete f))))
      (and (= event spec_allowed)
           (=> (not spec_allowed) (and (not event) (= b_next b)))
           (=> spec_allowed (and (present b_next) (suppressed b_next)))))))

(declare-datatype PendingSlot
  ((mk-pending
    (slot_exists Bool)
    (slot_live Bool)
    (slot_failed Bool)
    (slot_retired Bool)
    (child_match Bool)
    (gen_match Bool)
    (scope_match Bool)
    (fp_match Bool)
    (bytes_match Bool)
    (digest_match Bool)
    (invocation_id Int))))

(declare-datatype UnsolicitedReceipt
  ((mk-unsolicited
    (receipt_verified Bool)
    (child_match_u Bool)
    (gen_match_u Bool)
    (scope_match_u Bool)
    (active_winner Bool)
    (fp_match_u Bool)
    (bytes_match_u Bool)
    (digest_match_u Bool)
    (untransformed_u Bool)
    (receipt_id Int))))

(define-sort RetiredOrigins () (Array Int Bool))
(declare-datatype Retirement
  ((mk-retirement (remaining_slot PendingSlot) (retired_origins RetiredOrigins))))

(define-fun retire_pending ((p PendingSlot) (retired RetiredOrigins)) Retirement
  (mk-retirement
    (mk-pending false false (slot_failed p) true (child_match p) (gen_match p)
                (scope_match p) (fp_match p) (bytes_match p) (digest_match p) (invocation_id p))
    (store retired (invocation_id p) true)))

(define-fun rg_pending_branch ((p PendingSlot) (u UnsolicitedReceipt)) Bool
  (and (slot_exists p) (slot_live p) (not (slot_failed p)) (not (slot_retired p))
       (child_match p) (gen_match p) (scope_match p)
       (fp_match p) (bytes_match p) (digest_match p)
       (= (invocation_id p) (receipt_id u))))

(define-fun rg_unsolicited_branch
  ((p PendingSlot) (u UnsolicitedReceipt) (retired RetiredOrigins)) Bool
  (and (not (slot_exists p)) (not (select retired (receipt_id u)))
       (receipt_verified u) (child_match_u u) (gen_match_u u) (scope_match_u u)
       (active_winner u) (fp_match_u u) (bytes_match_u u)
       (digest_match_u u) (untransformed_u u)))

(define-fun rg_native_fold
  ((b BindingState) (full_cand Bool) (path_ok Bool) (host_vis Bool)
   (p PendingSlot) (u UnsolicitedReceipt) (retired RetiredOrigins)) BindingState
  (shared_delivery_fold b
    (and full_cand path_ok host_vis
         (or (rg_pending_branch p u) (rg_unsolicited_branch p u retired)))))

(define-fun retirement_preserves_origin
  ((b BindingState) (p PendingSlot) (u UnsolicitedReceipt) (retired RetiredOrigins)) Bool
  (let ((out (retire_pending p retired))
        (same_id (= (invocation_id p) (receipt_id u))))
    (let ((cleared (remaining_slot out)) (recorded (retired_origins out)))
      (=> (slot_exists p)
          (and (not (slot_exists cleared))
               (not (slot_live cleared))
               (slot_retired cleared)
               (= (invocation_id cleared) (invocation_id p))
               (= (select recorded (receipt_id u)) (or same_id (select retired (receipt_id u))))
               (=> same_id (= (rg_native_fold b true true true cleared u recorded) b)))))))

; THM-RG-02: Check both binding fields on rejection and compare either authorized
; branch with the matching MCP/CLI delivery event on the same starting binding.
(define-fun obl_THM-RG-02 () Bool
  (forall ((b BindingState) (full_cand Bool) (path_ok Bool) (host_vis Bool)
           (p PendingSlot) (u UnsolicitedReceipt) (retired RetiredOrigins))
    (let ((native (rg_native_fold b full_cand path_ok host_vis p u retired))
          (spec_pending
            (and (slot_exists p) (slot_live p) (not (slot_failed p))
                 (not (slot_retired p)) (child_match p) (gen_match p)
                 (scope_match p) (fp_match p) (bytes_match p) (digest_match p)
                 (= (receipt_id u) (invocation_id p))))
          (spec_unsolicited
            (and (not (slot_exists p)) (not (select retired (receipt_id u)))
                 (receipt_verified u) (child_match_u u) (gen_match_u u)
                 (scope_match_u u) (active_winner u) (fp_match_u u) (bytes_match_u u)
                 (digest_match_u u) (untransformed_u u))))
      (let ((authorized (and full_cand path_ok host_vis (or spec_pending spec_unsolicited))))
        (let ((mcp_cli (shared_delivery_fold b authorized)))
          (and (not (and spec_pending spec_unsolicited))
               (=> authorized (and (= native mcp_cli) (present native) (suppressed native)))
               (=> (not authorized) (and (= native b) (= mcp_cli b)))
               (retirement_preserves_origin b p u retired)))))))

(declare-datatype Scope
  ((mk-scope (session_id Int) (generation Int))))

(declare-datatype Focus
  ((mk-focus
    (focus_scope Scope)
    (revision Int)
    (expires_ms Int)
    (pending (_ BitVec 64))
    (pending_weak (_ BitVec 64))
    (covered (_ BitVec 64)))))

(declare-datatype TouchState
  ((mk-touch
    (focus Focus)
    (binding_present Bool)
    (prompt_seq Int)
    (ema_bps Int)
    (output_count Int)
    (post_count Int))))

(declare-datatype ScopeTransition
  ((mk-transition (source TouchState) (destination TouchState))))

(define-fun zero_mask () (_ BitVec 64) #x0000000000000000)

(define-fun touch_apply ((s TouchState) (ds (_ BitVec 64)) (dw (_ BitVec 64))) TouchState
  (let ((f (focus s)))
    (mk-touch (mk-focus (focus_scope f) (revision f) (expires_ms f)
                        (bvor (pending f) ds) (bvor (pending_weak f) dw) (covered f))
              (binding_present s) (prompt_seq s) (ema_bps s)
              (output_count s) (post_count s))))

(define-fun touch_consume_mask ((bits (_ BitVec 64)) (snapshot (_ BitVec 64))) (_ BitVec 64)
  (bvand bits (bvnot snapshot)))

(define-fun consume_focus ((current Focus) (snap Focus) (now Int)) Focus
  (ite (and (= (focus_scope current) (focus_scope snap)) (= (revision current) (revision snap))
            (= (expires_ms current) (expires_ms snap)) (< now (expires_ms current)))
       (mk-focus (focus_scope current) (revision current) (expires_ms current)
                 (touch_consume_mask (pending current) (pending snap))
                 (touch_consume_mask (pending_weak current) (pending_weak snap))
                 (bvor (covered current) (pending snap)))
       current))

(define-fun empty_focus ((target Scope)) Focus
  (mk-focus target 0 0 zero_mask zero_mask zero_mask))

(define-fun invalidate_generation ((old TouchState)) ScopeTransition
  (let ((origin (focus_scope (focus old))))
    (mk-transition old
      (mk-touch (empty_focus (mk-scope (session_id origin) (+ (generation origin) 1)))
                false (+ (prompt_seq old) 1) (ema_bps old) (output_count old) (post_count old)))))

(define-fun fork_session ((parent TouchState) (child_id Int)) ScopeTransition
  (mk-transition parent (mk-touch (empty_focus (mk-scope child_id 0)) false 0 0 0 0)))

(define-fun reset_isolated ((s TouchState) (child_id Int)) Bool
  (let ((fk (fork_session s child_id))
        (inv (invalidate_generation s))
        (origin (focus_scope (focus s))))
    (let ((child (destination fk)) (fresh (destination inv)))
      (let ((child_focus (focus child)) (fresh_focus (focus fresh)))
        (and (= (source fk) s) (= (source inv) s)
             (not (= (focus_scope child_focus) origin))
             (not (= (focus_scope fresh_focus) origin))
             (= child
                (mk-touch (mk-focus (mk-scope child_id 0) 0 0 zero_mask zero_mask zero_mask)
                          false 0 0 0 0))
             (= fresh
                (mk-touch (mk-focus (mk-scope (session_id origin) (+ (generation origin) 1))
                                    0 0 zero_mask zero_mask zero_mask)
                          false (+ (prompt_seq s) 1) (ema_bps s) (output_count s) (post_count s))))))))

(define-fun focus_consumes_snapshot
  ((s TouchState) (ds (_ BitVec 64)) (dw (_ BitVec 64)) (other Focus) (now Int)) Bool
  (let ((snap (focus s)) (current (focus (touch_apply s ds dw))))
    (let ((consumed (consume_focus current snap now)))
      (and
        (=> (< now (expires_ms snap))
            (= consumed
               (mk-focus (focus_scope snap) (revision snap) (expires_ms snap)
                         (bvand (bvor (pending snap) ds) (bvnot (pending snap)))
                         (bvand (bvor (pending_weak snap) dw) (bvnot (pending_weak snap)))
                         (bvor (covered snap) (pending snap)))))
        (=> (>= now (expires_ms snap)) (= consumed current))
        (=> (or (not (= (focus_scope other) (focus_scope snap)))
                (not (= (revision other) (revision snap)))
                (not (= (expires_ms other) (expires_ms snap)))
                (>= now (expires_ms other)))
            (= (consume_focus other snap now) other))))))

; THM-RG-03: Verify the touch and snapshot-consume interleaving, then check
; source and destination state across the scope changes.
(define-fun obl_THM-RG-03 () Bool
  (forall ((s TouchState) (ds (_ BitVec 64)) (dw (_ BitVec 64))
           (ns (_ BitVec 64)) (nw (_ BitVec 64)) (other Focus) (now Int) (child_id Int))
    (=> (not (= child_id (session_id (focus_scope (focus s)))))
        (let ((touched (touch_apply s ds dw)) (f (focus s)))
          (and
            (= touched
               (mk-touch (mk-focus (focus_scope f) (revision f) (expires_ms f)
                                   (bvor (pending f) ds) (bvor (pending_weak f) dw) (covered f))
                         (binding_present s) (prompt_seq s) (ema_bps s) (output_count s) (post_count s)))
            (= (touch_apply touched ds dw) touched)
            (focus_consumes_snapshot touched ns nw other now)
            (reset_isolated touched child_id))))))

(declare-datatype Permit
  ((mk-permit (committed Bool) (permit_ts Int) (record_id Int))))

; The trace starts with up to two prior permits and can append two more.
(declare-datatype PermitLog
  ((mk-log (latest Permit) (previous Permit) (older Permit) (oldest Permit))))

(define-fun empty_permit () Permit (mk-permit false 0 (- 1)))

(declare-datatype GovCounters
  ((mk-gov (turn Int) (session Int) (minute Int) (next_permit Int) (permits PermitLog))))

(declare-datatype GovCaps
  ((mk-caps
    (turn_cap Int) (session_cap Int) (minute_cap Int)
    (turn_fin Bool) (session_fin Bool) (minute_fin Bool))))

(declare-datatype GovRequest
  ((mk-request
    (sample_ms Int) (retry_until_ms Int) (breaker_ok Bool) (deadline Int)
    (phase_posts Int) (phase_allowed Bool))))

(declare-datatype GovOutcome
  ((mk-gov-out (after GovCounters) (granted Bool) (permit_id Int))))

(declare-datatype FollowupKind ((next-post) (retry) (fallback)))
(declare-datatype FirstResponse ((retryable) (unsupported) (throttled) (other-response)))
(declare-datatype Followup
  ((mk-followup
    (followup_kind FollowupKind) (first_response FirstResponse)
    (item_count Int) (cooldown Int) (retry_after Int))))

(define-fun max_int ((x Int) (y Int)) Int
  (ite (>= x y) x y))

(define-fun ceil_div ((n Int) (d Int)) Int
  (div (+ n (- d 1)) d))

(define-fun gov_retry_update ((stored Int) (now Int) (cooldown Int) (retry_after Int)) Int
  (max_int stored (max_int (+ now cooldown) retry_after)))

(define-fun active_permit ((p Permit) (now Int)) Int
  (ite (and (committed p) (> (permit_ts p) (- now 60000)) (<= (permit_ts p) now)) 1 0))

(define-fun gov_minute_count ((log PermitLog) (now Int)) Int
  (+ (active_permit (latest log) now) (active_permit (previous log) now)
     (active_permit (older log) now) (active_permit (oldest log) now)))

(define-fun gov_sample ((c GovCounters) (now Int)) GovCounters
  (mk-gov (turn c) (session c) (gov_minute_count (permits c) now) (next_permit c) (permits c)))

(define-fun gov_eligible ((req GovRequest)) Bool
  (and (phase_allowed req) (<= 1 (phase_posts req))
       (>= (sample_ms req) (retry_until_ms req))
       (breaker_ok req) (<= (sample_ms req) (deadline req))))

(define-fun gov_room ((c GovCounters) (caps GovCaps) (posts Int)) Bool
  (and (or (not (turn_fin caps)) (<= (+ (turn c) posts) (turn_cap caps)))
       (or (not (session_fin caps)) (<= (+ (session c) posts) (session_cap caps)))
       (or (not (minute_fin caps)) (<= (+ (minute c) posts) (minute_cap caps)))))

(define-fun gov_step ((c GovCounters) (caps GovCaps) (req GovRequest)) GovOutcome
  (let ((log (permits c)))
    (ite (and (gov_eligible req) (gov_room c caps (phase_posts req)))
         (mk-gov-out
           (mk-gov (+ (turn c) 1) (+ (session c) 1) (+ (minute c) 1) (+ (next_permit c) 1)
                   (mk-log (mk-permit true (sample_ms req) (next_permit c))
                           (latest log) (previous log) (older log)))
           true
           (next_permit c))
         (mk-gov-out c false (- 1)))))

(define-fun followup_request
  ((first GovRequest) (followup Followup) (first_granted Bool) (now Int) (breaker Bool)) GovRequest
  (let ((kind (followup_kind followup)) (response (first_response followup))
        (items (item_count followup)) (stored (retry_until_ms first)))
    (mk-request
      now
      (ite (and first_granted (= response throttled))
           (gov_retry_update stored (sample_ms first) (cooldown followup) (retry_after followup))
           stored)
      breaker
      (deadline first)
      (ite (= kind next-post) 1 (ite (= kind retry) (ceil_div items 64) (ceil_div items 15)))
      (or (= kind next-post)
          (and first_granted (= kind retry) (or (= response retryable) (= response throttled)))
          (and first_granted (= kind fallback) (= response unsupported))))))

(define-fun exact_embargo ((actual Int) (stored Int) (cooling_end Int) (retry_after Int)) Bool
  (and (>= actual stored) (>= actual cooling_end) (>= actual retry_after)
       (or (= actual stored) (= actual cooling_end) (= actual retry_after))))

(define-fun followup_correct
  ((first GovRequest) (followup Followup) (first_granted Bool) (req GovRequest)) Bool
  (let ((kind (followup_kind followup)) (response (first_response followup))
        (items (item_count followup)) (posts (phase_posts req))
        (updated (retry_until_ms req)) (stored (retry_until_ms first)))
    (let ((cooling (and first_granted (= response throttled))))
      (and
        (= (phase_allowed req)
           (or (= kind next-post)
               (and first_granted
                    (or (and (= kind fallback) (= response unsupported))
                        (and (= kind retry) (or (= response retryable) (= response throttled)))))))
        (= (deadline req) (deadline first))
        (=> (= kind next-post) (= posts 1))
        (=> (= kind retry) (and (< (* (- posts 1) 64) items) (<= items (* posts 64))))
        (=> (= kind fallback) (and (< (* (- posts 1) 15) items) (<= items (* posts 15))))
        (=> (not cooling) (= updated stored))
        (=> cooling
            (exact_embargo updated stored (+ (sample_ms first) (cooldown followup))
                           (retry_after followup)))))))

(define-fun reference_active ((live Bool) (ts Int) (now Int)) Int
  (ite (and live (<= 0 (- now ts)) (< (- now ts) 60000)) 1 0))

(define-fun exact_admission
  ((c GovCounters) (caps GovCaps) (req GovRequest) (active Int) (out GovOutcome)) Bool
  (let ((posts (phase_posts req)) (log (permits c)))
    (let ((allowed
            (and (phase_allowed req) (> posts 0) (breaker_ok req)
                 (not (< (sample_ms req) (retry_until_ms req))) (not (> (sample_ms req) (deadline req)))
                 (or (not (turn_fin caps)) (>= (- (turn_cap caps) (turn c)) posts))
                 (or (not (session_fin caps)) (>= (- (session_cap caps) (session c)) posts))
                 (or (not (minute_fin caps)) (>= (- (minute_cap caps) active) posts)))))
      (and
        (= (minute c) active)
        (= (granted out) allowed)
        (=> allowed
            (and
              (= (permit_id out) (next_permit c))
              (= (after out)
                 (mk-gov (+ 1 (turn c)) (+ 1 (session c)) (+ 1 active) (+ 1 (next_permit c))
                         (mk-log (mk-permit true (sample_ms req) (next_permit c))
                                 (latest log) (previous log) (older log))))))
        (=> (not allowed) (and (= (after out) c) (= (permit_id out) (- 1))))))))

(define-fun preserves_caps
  ((c0 GovCounters) (c2 GovCounters) (caps GovCaps) (no_future Bool)) Bool
  (and (=> (turn_fin caps) (<= (turn c2) (max_int (turn c0) (turn_cap caps))))
       (=> (session_fin caps) (<= (session c2) (max_int (session c0) (session_cap caps))))
       (=> (and (minute_fin caps) no_future)
           (<= (minute c2) (max_int (minute c0) (minute_cap caps))))))

; THM-GOV-01-DEBIT: Each granted POST adds one timestamped permit. The second
; decision recounts the same log at its own clock sample, including the first
; permit only while active. Retry and fallback use the same debit transition.
(define-fun obl_THM-GOV-01-DEBIT () Bool
  (forall ((seed1 Permit) (seed2 Permit) (turn_used Int) (session_used Int) (next_id Int)
           (caps GovCaps) (now1 Int) (now2 Int) (stored Int) (until Int)
           (breaker1 Bool) (breaker2 Bool) (followup Followup))
    (=> (and (<= 0 turn_used) (<= 0 session_used) (<= 0 next_id) (<= now1 now2)
             (<= 1 (item_count followup)) (<= (item_count followup) 128)
             (<= 0 (cooldown followup)) (<= 0 (retry_after followup))
             (=> (committed seed1) (< (record_id seed1) next_id))
             (=> (committed seed2) (< (record_id seed2) next_id)))
        (let ((initial (mk-gov turn_used session_used 0 next_id
                              (mk-log seed1 seed2 empty_permit empty_permit)))
              (req1 (mk-request now1 stored breaker1 until 1 true))
              (minute0 (+ (reference_active (committed seed1) (permit_ts seed1) now1)
                          (reference_active (committed seed2) (permit_ts seed2) now1)))
              (no_future (and (=> (committed seed1) (<= (permit_ts seed1) now1))
                              (=> (committed seed2) (<= (permit_ts seed2) now1)))))
          (let ((c0 (gov_sample initial now1)))
            (let ((r1 (gov_step c0 caps req1)))
              (let ((c1 (gov_sample (after r1) now2))
                    (req2 (followup_request req1 followup (granted r1) now2 breaker2))
                    (minute1 (+ (reference_active (committed seed1) (permit_ts seed1) now2)
                                (reference_active (committed seed2) (permit_ts seed2) now2)
                                (reference_active (granted r1) now1 now2))))
                (let ((r2 (gov_step c1 caps req2)))
                  (and
                    (exact_admission c0 caps req1 minute0 r1)
                    (exact_admission c1 caps req2 minute1 r2)
                    (followup_correct req1 followup (granted r1) req2)
                    (= (sample_ms req2) now2) (= (breaker_ok req2) breaker2)
                    (=> (and (granted r1) (granted r2)) (not (= (permit_id r1) (permit_id r2))))
                    (=> (= now1 now2) (= (minute c1) (minute (after r1))))
                    (= (minute (after r2)) (+ minute1 (ite (granted r2) 1 0)))
                    (= (minute (after r2)) (gov_minute_count (permits (after r2)) now2))
                    (preserves_caps c0 (after r2) caps no_future))))))))))

(define-fun worst_case_posts ((n Int)) Int
  (+ (ceil_div n 64) (ceil_div n 15)))

; THM-GOV-01-CEILING: Exact ceiling-division coverage and minimality for both
; divisors (64 and 15), plus exact boundary totals 6 (n=64) and 11 (n=128).
(define-fun obl_THM-GOV-01-CEILING () Bool
  (forall ((n Int))
    (let ((p (ceil_div n 64))
          (c (ceil_div n 15)))
      (and
        (=> (and (<= 1 n) (<= n 128))
            (and (< (* (- p 1) 64) n)
                 (<= n (* p 64))
                 (< (* (- c 1) 15) n)
                 (<= n (* c 15))
                 (<= (+ p c) 11)))
        (=> (and (<= 1 n) (<= n 64)) (<= (+ p c) 6))
        (= (worst_case_posts 64) 6)
        (= (worst_case_posts 128) 11)))))

(declare-datatype CacheKey
  ((mk-cache-key
    (schema_ver Int)
    (endpoint_key Int)
    (model_pin Int)
    (policy_rev Int)
    (scope_digest Int)
    (catalog_fp Int)
    (mode Int)
    (template_rev Int)
    (state_hash Int)
    (ordered_prompt_hash Int)
    (bodies_group_hash Int))))

; Decision kinds: 0 = SkipLocal, 1 = ServeCache, 2 = CallScorer.
(declare-datatype DecideOutcome
  ((mk-decide (kind Int) (debit_delta Int) (delivered_after Bool))))

(define-fun cache_fresh ((now Int) (created Int) (ttl Int)) Bool
  (and (<= 0 (- now created)) (< (- now created) ttl)))

(define-fun cache_hit
  ((authorized Bool) (complete_valid Bool) (now Int) (created Int) (ttl Int)
   (req CacheKey) (ent CacheKey)) Bool
  (and authorized complete_valid (cache_fresh now created ttl) (= req ent)))

(define-fun decide_outcome
  ((skip_local Bool) (authorized Bool) (complete_valid Bool) (delivered_before Bool)
   (now Int) (created Int) (ttl Int) (req CacheKey) (ent CacheKey)) DecideOutcome
  (ite skip_local
       (mk-decide 0 0 delivered_before)
       (ite (cache_hit authorized complete_valid now created ttl req ent)
            (mk-decide 1 0 delivered_before)
            (mk-decide 2 1 delivered_before))))

; THM-GOV-02-CACHE: The reference match enumerates all 11 cache key fields and
; determines the exact outcome, debit, and unchanged delivery for each branch.
(define-fun obl_THM-GOV-02-CACHE () Bool
  (forall ((skip_local Bool) (authorized Bool) (complete_valid Bool)
           (delivered_before Bool) (now Int) (created Int) (ttl Int)
           (req CacheKey) (ent CacheKey))
    (let ((out (decide_outcome skip_local authorized complete_valid delivered_before
                               now created ttl req ent))
          (spec_hit
            (and (not skip_local) authorized complete_valid
                 (<= created now) (< now (+ created ttl))
                 (= (schema_ver req) (schema_ver ent))
                 (= (endpoint_key req) (endpoint_key ent))
                 (= (model_pin req) (model_pin ent))
                 (= (policy_rev req) (policy_rev ent))
                 (= (scope_digest req) (scope_digest ent))
                 (= (catalog_fp req) (catalog_fp ent))
                 (= (mode req) (mode ent))
                 (= (template_rev req) (template_rev ent))
                 (= (state_hash req) (state_hash ent))
                 (= (ordered_prompt_hash req) (ordered_prompt_hash ent))
                 (= (bodies_group_hash req) (bodies_group_hash ent)))))
      (let ((spec_call (and (not skip_local) (not spec_hit))))
        (and
          (= (= (kind out) 0) skip_local)
          (= (= (kind out) 1) spec_hit)
          (= (= (kind out) 2) spec_call)
          (= (debit_delta out) (ite spec_call 1 0))
          (= (delivered_after out) delivered_before))))))
