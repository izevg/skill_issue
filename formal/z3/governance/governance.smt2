; SMT-LIB2 governance obligations for Phase 1A:
; THM-OVL-01-DELIVERY, THM-OVL-02-QUARANTINE, THM-OVL-03-FACET-INV, THM-OVL-04-EVIDENCE-STALE.

(declare-datatype OverlayInput
  ((mk-overlay
    (ns_root_count Int)
    (duplicate_key Bool)
    (skill_exists Bool)
    (expected_text_digest Int)
    (live_text_digest Int)
    (alias_count Int)
    (approved_at_ms Int))))

(declare-datatype OverlayCompiled
  ((mk-compiled (is_active Bool) (is_quarantined Bool) (active_alias_count Int))))

(define-fun compile_overlay ((o OverlayInput)) OverlayCompiled
  (let ((ok (and (= (ns_root_count o) 1)
                 (not (duplicate_key o))
                 (skill_exists o)
                 (= (expected_text_digest o) (live_text_digest o))
                 (> (alias_count o) 0)
                 (<= (alias_count o) 32)
                 (> (approved_at_ms o) 0))))
    (ite ok
         (mk-compiled true false (alias_count o))
         (mk-compiled false true 0))))

; Delivery identity depends strictly on (text_digest, resource_digest), never alias_set_digest.
(define-fun delivery_identity ((text_digest Int) (resource_digest Int)) Int
  (+ (* 1000003 text_digest) resource_digest))

(define-fun remains_delivered
  ((was_delivered Bool) (delivered_id Int) (text_digest Int) (resource_digest Int)) Bool
  (and was_delivered (= delivered_id (delivery_identity text_digest resource_digest))))

; THM-OVL-01-DELIVERY: Alias-only updates preserve delivery_identity and delivered suppression.
(define-fun obl_THM-OVL-01-DELIVERY () Bool
  (forall ((text_digest Int) (resource_digest Int) (alias_before Int) (alias_after Int)
           (was_delivered Bool) (delivered_id Int))
    (let ((id_before (delivery_identity text_digest resource_digest))
          (id_after (delivery_identity text_digest resource_digest)))
      (=> (and (not (= alias_before alias_after))
               (remains_delivered was_delivered delivered_id text_digest resource_digest))
          (and (= id_before id_after)
               (remains_delivered was_delivered delivered_id text_digest resource_digest))))))

; THM-OVL-02-QUARANTINE: Stale text_digest, unmapped/ambiguous namespace, duplicate key,
; missing skill, or zero approval quarantines the entry and yields zero compiled aliases.
(define-fun obl_THM-OVL-02-QUARANTINE () Bool
  (forall ((o OverlayInput))
    (let ((c (compile_overlay o))
          (bad (or (not (= (ns_root_count o) 1))
                   (duplicate_key o)
                   (not (skill_exists o))
                   (not (= (expected_text_digest o) (live_text_digest o)))
                   (<= (alias_count o) 0)
                   (> (alias_count o) 32)
                   (<= (approved_at_ms o) 0))))
      (and (= (is_quarantined c) bad)
           (= (is_active c) (not bad))
           (=> bad (and (not (is_active c)) (= (active_alias_count c) 0)))))))

(define-fun stage1_eligible
  ((active Bool) (recommendable Bool) (muted Bool) (workflow_only Bool)
   (roles_hash Int) (domain_id Int) (scope_tier Int)) Bool
  (and active recommendable (not muted) (not workflow_only)))

(define-fun stage1_weighted_tf
  ((c_name Int) (c_desc Int) (c_kw Int) (c_head Int) (c_body Int)
   (roles_hash Int) (domain_id Int) (scope_tier Int)) Int
  (+ (* 8 c_name) (* 3 c_desc) (* 5 c_kw) (* 4 c_head) c_body))

; THM-OVL-03-FACET-INV: Advisory facets leave Stage 1 eligibility and weighted TF invariant.
(define-fun obl_THM-OVL-03-FACET-INV () Bool
  (forall ((active Bool) (recommendable Bool) (muted Bool) (workflow_only Bool)
           (c_name Int) (c_desc Int) (c_kw Int) (c_head Int) (c_body Int)
           (r1 Int) (d1 Int) (t1 Int) (r2 Int) (d2 Int) (t2 Int))
    (and (= (stage1_eligible active recommendable muted workflow_only r1 d1 t1)
            (stage1_eligible active recommendable muted workflow_only r2 d2 t2))
         (= (stage1_weighted_tf c_name c_desc c_kw c_head c_body r1 d1 t1)
            (stage1_weighted_tf c_name c_desc c_kw c_head c_body r2 d2 t2)))))

(define-fun replay_verified_valid
  ((p_corpus Int) (p_rules Int) (p_alias Int) (p_test Int)
   (l_corpus Int) (l_rules Int) (l_alias Int) (l_test Int) (has_test Bool)) Bool
  (and has_test
       (= p_corpus l_corpus)
       (= p_rules l_rules)
       (= p_alias l_alias)
       (= p_test l_test)))

; THM-OVL-04-EVIDENCE-STALE: Any mismatched pinned digest invalidates local_replay_verified.
(define-fun obl_THM-OVL-04-EVIDENCE-STALE () Bool
  (forall ((pc Int) (pr Int) (pa Int) (pt Int)
           (lc Int) (lr Int) (la Int) (lt Int) (has_test Bool))
    (=> (or (not has_test)
            (not (= pc lc)) (not (= pr lr)) (not (= pa la)) (not (= pt lt)))
        (not (replay_verified_valid pc pr pa pt lc lr la lt has_test)))))
