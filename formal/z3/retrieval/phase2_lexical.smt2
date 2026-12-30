; SMT-LIB2 obligations for Phase 2 bounded concept_signal with evidence precedence,
; derived pre-concept is_lexical_winner (excluding +0.5 project bonus), non-evicting
; lexical priority, analyzer/glossary delivery_identity invariance, and topic-drift isolation.

(define-fun min_int ((a Int) (b Int)) Int (ite (<= a b) a b))
(define-fun max_int ((a Int) (b Int)) Int (ite (>= a b) a b))

(define-fun clamp_nonneg ((x Int)) Int (ite (< x 0) 0 x))
(define-fun clamp_concept ((w Int)) Int (min_int (clamp_nonneg w) 2500))
(define-fun cap_total_signal ((s Int)) Int (min_int (clamp_nonneg s) 7500))

; Evidence provenance precedence: Literal(4) > Alias(3) > Stem(2) > Concept(1),
; tie-broken by clamped weight. Exact parity with Rust `better_hit`.
(define-fun ev_better ((k1 Int) (w1 Int) (k2 Int) (w2 Int)) Bool
  (or (> k1 k2)
      (and (= k1 k2) (> (clamp_concept w1) (clamp_concept w2)))))

; Deduplicated 2-hit combination with evidence provenance precedence.
(define-fun dedup_two_prec ((id1 Int) (k1 Int) (w1 Int) (id2 Int) (k2 Int) (w2 Int)) Int
  (let ((c1 (clamp_concept w1))
        (c2 (clamp_concept w2)))
    (cap_total_signal
      (ite (= id1 id2)
           (ite (ev_better k1 w1 k2 w2) c1 c2)
           (+ c1 c2)))))

; Direct pre-concept lexical evidence (bm25_neg + exact_id), strictly excluding +0.5 project bonus.
(define-fun direct_lexical ((bm25_neg Int) (exact_id Bool)) Int
  (+ (clamp_nonneg bm25_neg) (ite exact_id 10000 0)))

; Derived lexical winner predicate matching Rust `shortlist.rs::raw_score`.
(define-fun is_lex_winner ((bm25_neg Int) (exact_id Bool) (proj_match Bool)) Bool
  (> (direct_lexical bm25_neg exact_id) 0))

; Pre-concept raw score: structural +0.5 (5000 bps) applies ONLY to positive lexical winners.
(define-fun pre_concept_raw ((bm25_neg Int) (exact_id Bool) (proj_match Bool)) Int
  (ite (is_lex_winner bm25_neg exact_id proj_match)
       (+ (direct_lexical bm25_neg exact_id) (ite proj_match 5000 0))
       0))

; Non-evicting Stage 1 comparator: derived lexical winner always outranks concept-only hit.
(define-fun p2_rank_lt
  ((lex1 Bool) (s1 Int) (sc1 Int) (sk1 Int)
   (lex2 Bool) (s2 Int) (sc2 Int) (sk2 Int)) Bool
  (or
    (and lex1 (not lex2))
    (and (= lex1 lex2)
         (or (> s1 s2)
             (and (= s1 s2)
                  (or (< sc1 sc2)
                      (and (= sc1 sc2) (< sk1 sk2))))))))

; Delivery identity depends strictly on content text digest and resource digest,
; never on analyzer_version or glossary_version.
(define-fun delivery_identity ((text_dig Int) (res_dig Int) (analyzer_ver Int) (glossary_ver Int)) Int
  (+ (* 1000000 text_dig) res_dig))

; Topic drift reset decision depends strictly on isolated surface drift bps >= 7000,
; independent of Phase 2 retrieval arm flags.
(define-fun drift_reset ((surface_drift_bps Int) (arm_lit Bool) (arm_morph Bool) (arm_ac Bool)) Bool
  (>= surface_drift_bps 7000))

(define-fun obl_THM-P2-CONCEPT-BOUND () Bool
  (forall ((id1 Int) (k1 Int) (w1 Int) (id2 Int) (k2 Int) (w2 Int))
    (let ((sig (dedup_two_prec id1 k1 w1 id2 k2 w2)))
      (and (<= 0 sig)
           (<= sig 7500)
           (=> (= id1 id2) (<= sig 2500))
           (=> (and (= id1 id2) (= k1 4) (= w1 0) (= k2 1)) (= sig 0))))))

(define-fun obl_THM-P2-NO-LEX-EVICT () Bool
  (forall ((bm1 Int) (ex1 Bool) (p1 Bool) (sc1 Int) (sk1 Int) (c1 Int)
           (p2 Bool) (sc2 Int) (sk2 Int) (c2 Int))
    (=> (or (> bm1 0) ex1)
        (let ((lex1 (is_lex_winner bm1 ex1 p1))
              (lex2 (is_lex_winner 0 false p2))
              (pre1 (pre_concept_raw bm1 ex1 p1))
              (pre2 (pre_concept_raw 0 false p2))
              (tot1 (+ (pre_concept_raw bm1 ex1 p1) (cap_total_signal c1)))
              (tot2 (cap_total_signal c2)))
          (and lex1
               (not lex2)
               (= pre2 0)
               (> pre1 0)
               (p2_rank_lt lex1 tot1 sc1 sk1 lex2 tot2 sc2 sk2)
               (not (p2_rank_lt lex2 tot2 sc2 sk2 lex1 tot1 sc1 sk1)))))))

(define-fun obl_THM-P2-DELIVERY-INV () Bool
  (forall ((t Int) (r Int) (a1 Int) (g1 Int) (a2 Int) (g2 Int))
    (= (delivery_identity t r a1 g1)
       (delivery_identity t r a2 g2))))

(define-fun obl_THM-P2-DRIFT-ISO () Bool
  (forall ((d Int) (l1 Bool) (m1 Bool) (c1 Bool) (l2 Bool) (m2 Bool) (c2 Bool))
    (= (drift_reset d l1 m1 c1)
       (drift_reset d l2 m2 c2))))
