; Declarations and obligation definitions only for THM-RANK-02 and THM-RANK-04.
; Verifies exact rational half-up quantization to integer basis points [0..10000],
; clamping, monotonicity, signed-zero canonicalization, and strict total ordering
; over (-score_bps, scope_root_id, skill_id).

(define-fun clamp_rat ((num Int) (den Int)) Int
  (ite (< num 0) 0 (ite (> num den) den num)))

(define-fun quantize_rat ((num Int) (den Int)) Int
  (div (+ (* 20000 (clamp_rat num den)) den) (* 2 den)))

; Signed zero model: canonicalize negative/positive zero to (0, den).
(define-fun quantize_signed ((is_neg Bool) (mag_num Int) (den Int)) Int
  (let ((signed_num (ite (= mag_num 0) 0 (ite is_neg (- mag_num) mag_num))))
    (quantize_rat signed_num den)))

; Strict comparator on (-score_bps, scope_ord, skill_ord).
(define-fun rank_lt
  ((s1 Int) (sc1 Int) (sk1 Int) (s2 Int) (sc2 Int) (sk2 Int)) Bool
  (or
    (> s1 s2)
    (and (= s1 s2)
         (or (< sc1 sc2)
             (and (= sc1 sc2) (< sk1 sk2))))))

(define-fun same_key ((sc1 Int) (sk1 Int) (sc2 Int) (sk2 Int)) Bool
  (and (= sc1 sc2) (= sk1 sk2)))

; THM-RANK-02: Strict total order on distinct scoped identities and no signed-zero anomaly.
(define-fun obl_THM-RANK-02-ORDER () Bool
  (forall
    ((s1 Int) (sc1 Int) (sk1 Int)
     (s2 Int) (sc2 Int) (sk2 Int)
     (s3 Int) (sc3 Int) (sk3 Int))
    (and
      ; Irreflexive
      (not (rank_lt s1 sc1 sk1 s1 sc1 sk1))
      ; Asymmetric
      (=> (rank_lt s1 sc1 sk1 s2 sc2 sk2)
          (not (rank_lt s2 sc2 sk2 s1 sc1 sk1)))
      ; Transitive
      (=> (and (rank_lt s1 sc1 sk1 s2 sc2 sk2)
               (rank_lt s2 sc2 sk2 s3 sc3 sk3))
          (rank_lt s1 sc1 sk1 s3 sc3 sk3))
      ; Trichotomy for distinct scoped keys (including same skill_id across scopes)
      (=> (not (same_key sc1 sk1 sc2 sk2))
          (or (rank_lt s1 sc1 sk1 s2 sc2 sk2)
              (rank_lt s2 sc2 sk2 s1 sc1 sk1))))))

(define-fun obl_THM-RANK-02-SIGNED-ZERO () Bool
  (forall ((den Int))
    (=> (> den 0)
        (and
          (= (quantize_signed true 0 den) 0)
          (= (quantize_signed false 0 den) 0)
          (= (quantize_signed true 0 den) (quantize_signed false 0 den))))))

; THM-RANK-04: Clamping range [0..10000], monotonicity, and exact correspondence fixtures.
(define-fun obl_THM-RANK-04-RANGE () Bool
  (forall ((num Int) (den Int))
    (=> (> den 0)
        (let ((q (quantize_rat num den)))
          (and (<= 0 q) (<= q 10000)
               (=> (<= num 0) (= q 0))
               (=> (>= num den) (= q 10000)))))))

(define-fun obl_THM-RANK-04-MONOTONIC () Bool
  (forall ((n1 Int) (d1 Int) (n2 Int) (d2 Int))
    (=> (and (> d1 0) (> d2 0) (<= (* n1 d2) (* n2 d1)))
        (<= (quantize_rat n1 d1) (quantize_rat n2 d2)))))

(define-fun obl_THM-RANK-04-FIXTURES () Bool
  (and
    (= (quantize_rat 35005 100000) 3501)
    (= (quantize_rat 350049999 1000000000) 3500)
    (= (quantize_rat 35015 100000) 3502)
    (= (quantize_rat 5 100000) 1)
    (= (quantize_rat 1 32) 313)
    (= (quantize_rat (- 1) 10) 0)
    (= (quantize_rat 11 10) 10000)))
