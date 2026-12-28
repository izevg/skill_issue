; Declarations and obligation definitions only for THM-ACT-01 through THM-ACT-06.
; Exact UTF-8 wrapper constants:
;   "Relevant skills:\n"               = 17 bytes
;   "Load with load_skill(skill_id).\n" = 32 bytes
;   full wrapper                        = 49 bytes
;   compact wrapper                     = 26 bytes ('Load with load_skill("").\n')
;   sample "- Optional: a — b\n"        = 20 bytes (em-dash U+2014 = 3 UTF-8 bytes)
;   full sample frame                   = 17 + 20 + 32 = 69 bytes (ceil(69/4) = 18 tokens)
;

(define-fun bps_valid ((x Int)) Bool
  (and (<= 0 x) (<= x 10000)))

(define-fun params_valid
  ((req_exit Int) (req_enter Int) (opt_exit Int) (opt_enter Int)
   (alpha Int) (drift_reset Int) (max_req Int) (max_opt Int) (max_tok Int)) Bool
  (and
    (<= 0 req_exit) (<= req_exit req_enter) (<= req_enter 10000)
    (<= 0 opt_exit) (<= opt_exit opt_enter) (<= opt_enter 10000)
    (<= opt_enter req_enter) (<= opt_exit req_exit)
    (<= 1 alpha) (<= alpha 10000)
    (<= 0 drift_reset) (<= drift_reset 10000)
    (<= 0 max_req) (<= 0 max_opt) (<= 0 max_tok)))

(define-fun ema_step ((alpha Int) (p Int) (prev Int)) Int
  (div (+ (+ (* alpha p) (* (- 10000 alpha) prev)) 5000) 10000))

(define-fun eff_req_bps ((prev_req Bool) (reset Bool) (req_exit Int) (req_enter Int)) Int
  (ite (and prev_req (not reset)) req_exit req_enter))

(define-fun eff_opt_bps
  ((prev_req Bool) (prev_opt Bool) (reset Bool) (opt_exit Int) (opt_enter Int)) Int
  (ite (and (or prev_req prev_opt) (not reset)) opt_exit opt_enter))

(define-fun ceil_div4 ((n Int)) Int
  (div (+ n 3) 4))

(define-fun conflicts_sym ((rel (Array Int Int Bool)) (a Int) (b Int)) Bool
  (or (select rel a b) (select rel b a)))

(define-fun conflict_free ((s (Array Int Bool)) (rel (Array Int Int Bool))) Bool
  (forall ((a Int) (b Int))
    (=> (and (not (= a b)) (select s a) (select s b))
        (not (conflicts_sym rel a b)))))

; Overflow packing result model:
;   mode 0 = empty (budget_exceeded or no candidates)
;   mode 1 = full frame (49-byte header+footer + escaped item lines)
;   mode 2 = compact frame (26-byte wrapper + escaped single required skill_id)
(define-fun frame_bytes ((mode Int) (line_sum Int) (id_bytes Int)) Int
  (ite (= mode 1) (+ 49 line_sum)
  (ite (= mode 2) (+ 26 id_bytes) 0)))

(define-fun emit_mode
  ((req_n Int) (opt_n Int) (line_sum Int) (id_bytes Int) (max_tok Int)) Int
  (ite (and (= req_n 0) (= opt_n 0)) 0
  (ite (<= (ceil_div4 (+ 49 line_sum)) max_tok) 1
  (ite (and (= req_n 1) (= opt_n 0) (<= (ceil_div4 (+ 26 id_bytes)) max_tok)) 2 0))))

; THM-ACT-01: Coupled Required/Optional step. Candidates excluded from Required
; (including those blocked by max_req) flow into the Optional pool and still obey max_opt.
(define-fun obl_THM-ACT-01 () Bool
  (forall ((r Int) (o Int) (max_r Int) (max_o Int)
           (elig Bool) (meets_req Bool) (meets_opt Bool) (no_conflict Bool))
    (=> (and (<= 0 max_r) (<= 0 max_o)
             (<= 0 r) (<= r max_r)
             (<= 0 o) (<= o max_o))
        (let ((take_r (and elig meets_req no_conflict (< r max_r))))
          (let ((r_next (ite take_r (+ r 1) r))
                (spilled_or_opt (and elig (not take_r) meets_opt (< o max_o))))
            (let ((o_next (ite spilled_or_opt (+ o 1) o)))
              (and (<= 0 r_next) (<= r_next max_r)
                   (<= 0 o_next) (<= o_next max_o)
                   (=> (and elig meets_req (>= r max_r) meets_opt (< o max_o))
                       (= o_next (+ o 1))))))))))

; The three ranked positions retain their identities through the shared scan and packing.
(declare-datatype Thresholds
  ((thresholds (req-exit Int) (req-enter Int) (opt-exit Int) (opt-enter Int)
               (max-required Int) (max-optional Int) (budget Int))))
(declare-datatype Candidate
  ((candidate (ema Int) (prev-req Bool) (prev-opt Bool) (reset Bool) (pinned Bool)
              (eligible Bool) (sentinel-ok Bool) (req-bytes Int) (opt-bytes Int) (id-bytes Int))))
(declare-datatype Ranked ((ranked (first Candidate) (second Candidate) (third Candidate))))
(declare-datatype Slots ((slots (slot-a Bool) (slot-b Bool) (slot-c Bool))))
(declare-datatype Tiers ((tiers (required Slots) (optional Slots))))
(declare-datatype Frame ((frame (mode Int) (items Tiers))))

(define-fun count ((s Slots)) Int
  (+ (ite (slot-a s) 1 0) (ite (slot-b s) 1 0) (ite (slot-c s) 1 0)))

(define-fun passes ((c Candidate)) Bool (and (eligible c) (sentinel-ok c)))

(define-fun take-req
  ((t Thresholds) (c Candidate) (size Int) (conflict Bool)) Bool
  (and (passes c) (< size (max-required t)) (not conflict)
       (or (pinned c) (>= (ema c) (eff_req_bps (prev-req c) (reset c) (req-exit t) (req-enter t))))))

(define-fun take-opt
  ((t Thresholds) (c Candidate) (size Int) (taken Bool)) Bool
  (and (passes c) (< size (max-optional t)) (not taken)
       (>= (ema c) (eff_opt_bps (prev-req c) (prev-opt c) (reset c) (opt-exit t) (opt-enter t)))))

(define-fun partition ((t Thresholds) (xs Ranked) (rel (Array Int Int Bool))) Tiers
  (let ((a (first xs)) (b (second xs)) (c (third xs)))
    (let ((ra (take-req t a 0 false)))
      (let ((rb (take-req t b (ite ra 1 0) (and ra (conflicts_sym rel 0 1))))
            (oa (take-opt t a 0 ra)))
        (let ((rc (take-req t c (+ (ite ra 1 0) (ite rb 1 0))
                            (or (and ra (conflicts_sym rel 0 2)) (and rb (conflicts_sym rel 1 2)))))
              (ob (take-opt t b (ite oa 1 0) rb)))
          (tiers (slots ra rb rc)
                 (slots oa ob (take-opt t c (+ (ite oa 1 0) (ite ob 1 0)) rc))))))))

(define-fun sum-slots ((s Slots) (a Int) (b Int) (c Int)) Int
  (+ (ite (slot-a s) a 0) (ite (slot-b s) b 0) (ite (slot-c s) c 0)))

(define-fun line-sum ((xs Ranked) (ts Tiers)) Int
  (+ (sum-slots (required ts) (req-bytes (first xs)) (req-bytes (second xs)) (req-bytes (third xs)))
     (sum-slots (optional ts) (opt-bytes (first xs)) (opt-bytes (second xs)) (opt-bytes (third xs)))))

(define-fun pop-tail ((s Slots)) Slots
  (slots (and (slot-a s) (or (slot-b s) (slot-c s)))
         (and (slot-b s) (slot-c s)) false))

(define-fun trim-overflow ((xs Ranked) (ts Tiers) (limit Int)) Tiers
  (let ((r (required ts)) (o (optional ts)))
    (ite (<= (ceil_div4 (+ 49 (line-sum xs ts))) limit) ts
         (ite (> (count o) 0) (tiers r (pop-tail o))
              (ite (> (count r) 1) (tiers (pop-tail r) o) ts)))))

(define-fun select-frame ((t Thresholds) (xs Ranked) (rel (Array Int Int Bool))) Frame
  (let ((limit (budget t)) (pre (partition t xs rel)) (empty (slots false false false)))
    (let ((ts (trim-overflow xs (trim-overflow xs (trim-overflow xs pre limit) limit) limit)))
      (let ((r (required ts)) (o (optional ts)))
        (let ((m (emit_mode (count r) (count o) (line-sum xs ts)
                            (sum-slots r (id-bytes (first xs)) (id-bytes (second xs)) (id-bytes (third xs)))
                            limit)))
          (frame m (tiers (ite (= m 0) empty r) (ite (= m 1) o empty))))))))

(define-fun valid-candidate ((c Candidate)) Bool
  (and (bps_valid (ema c)) (<= 0 (req-bytes c)) (<= 0 (opt-bytes c)) (<= 0 (id-bytes c))))

(define-fun obl_THM-ACT-02 () Bool
  (forall ((t Thresholds) (xs Ranked) (rel (Array Int Int Bool)))
    (=> (and (params_valid (req-exit t) (req-enter t) (opt-exit t) (opt-enter t)
                           7000 7000 (max-required t) (max-optional t) (budget t))
             (valid-candidate (first xs)) (valid-candidate (second xs)) (valid-candidate (third xs)))
        (let ((result (select-frame t xs rel)))
          (let ((r (required (items result))) (o (optional (items result))))
            (and
              (= (= (mode result) 0) (and (= (count r) 0) (= (count o) 0)))
              (=> (or (slot-a r) (slot-a o)) (and (eligible (first xs)) (sentinel-ok (first xs))))
              (=> (or (slot-b r) (slot-b o)) (and (eligible (second xs)) (sentinel-ok (second xs))))
              (=> (or (slot-c r) (slot-c o)) (and (eligible (third xs)) (sentinel-ok (third xs))))
              (=> (and (slot-a r) (slot-b r)) (not (conflicts_sym rel 0 1)))
              (=> (and (slot-a r) (slot-c r)) (not (conflicts_sym rel 0 2)))
              (=> (and (slot-b r) (slot-c r)) (not (conflicts_sym rel 1 2)))))))))

(define-fun example-candidate ((score Int) (prior-opt Bool) (gate Bool)) Candidate
  (candidate score false prior-opt false false gate true 20 20 1))

(define-fun obl_THM-ACT-02-OVERFLOW () Bool
  (let ((rel ((as const (Array Int Int Bool)) false))
        (tight (thresholds 5000 6500 2500 3500 3 3 18))
        (roomy (thresholds 5000 6500 2500 3500 3 3 28))
        (single (thresholds 5000 6500 2500 3500 3 3 7))
        (opts (ranked (example-candidate 3000 true true)
                      (example-candidate 2900 true true) (example-candidate 0 false false)))
        (reqs (ranked (example-candidate 8000 false true) (example-candidate 7500 false true)
                      (example-candidate 7000 false true))))
    (and
      (= (select-frame tight opts rel) (frame 1 (tiers (slots false false false) (slots true false false))))
      (= (select-frame roomy reqs (store rel 1 0 true))
         (frame 1 (tiers (slots true false true) (slots false true false))))
      (= (select-frame roomy reqs (store rel 0 1 true))
         (frame 1 (tiers (slots true false true) (slots false true false))))
      (= (select-frame tight reqs (store rel 1 0 true))
         (frame 1 (tiers (slots true false false) (slots false false false))))
      (= (select-frame single reqs (store rel 1 0 true))
         (frame 2 (tiers (slots true false false) (slots false false false)))))))

; THM-ACT-03: Hysteresis deadband stability for push candidates.
(define-fun obl_THM-ACT-03 () Bool
  (forall
    ((req_exit Int) (req_enter Int) (opt_exit Int) (opt_enter Int)
     (alpha Int) (drift_reset Int) (max_req Int) (max_opt Int) (max_tok Int)
     (ema Int) (prev_req Bool) (reset Bool) (pinned Bool)
     (eligible Bool) (sentinel_ok Bool) (has_cap Bool) (no_conflict Bool))
    (=> (and
          (params_valid req_exit req_enter opt_exit opt_enter
                        alpha drift_reset max_req max_opt max_tok)
          (< req_exit req_enter)
          (<= req_exit ema) (< ema req_enter)
          eligible sentinel_ok (not reset) has_cap no_conflict)
        (let ((enters_req (or pinned (>= ema (eff_req_bps prev_req reset req_exit req_enter)))))
          (and
            (=> prev_req enters_req)
            (=> (and (not prev_req) (not pinned)) (not enters_req)))))))

; THM-ACT-04: Integer EMA boundedness and fixed-point idempotence.
(define-fun obl_THM-ACT-04 () Bool
  (forall ((alpha Int) (p Int) (prev Int))
    (=> (and (bps_valid alpha) (bps_valid p) (bps_valid prev))
        (let ((e (ema_step alpha p prev)))
          (and (<= 0 e) (<= e 10000)
               (=> (= p prev) (= e p)))))))

; THM-ACT-05: General inductive proof of symmetric conflict exclusion for arbitrary
; accepted Required set size and arbitrary max_required.
(define-fun obl_THM-ACT-05-BASE () Bool
  (forall ((rel (Array Int Int Bool)))
    (conflict_free ((as const (Array Int Bool)) false) rel)))

(define-fun obl_THM-ACT-05-STEP () Bool
  (forall ((accepted (Array Int Bool)) (rel (Array Int Int Bool)) (cand Int))
    (=> (conflict_free accepted rel)
        (let ((insert_ok (not (exists ((r Int))
                                (and (select accepted r) (conflicts_sym rel r cand))))))
          (let ((next_set (ite insert_ok (store accepted cand true) accepted)))
            (conflict_free next_set rel))))))

; THM-ACT-06: Exact rendered UTF-8 token budget bound (49-byte full wrapper,
; 26-byte compact wrapper) plus exact 69-byte / 17-vs-18-token boundary fixture.
(define-fun obl_THM-ACT-06 () Bool
  (forall ((req_n Int) (opt_n Int) (line_sum Int) (id_bytes Int) (max_tok Int))
    (=> (and (<= 0 req_n) (<= 0 opt_n) (<= 0 line_sum) (<= 0 id_bytes) (<= 0 max_tok))
        (let ((mode (emit_mode req_n opt_n line_sum id_bytes max_tok)))
          (let ((emitted (frame_bytes mode line_sum id_bytes)))
            (and
              (=> (> emitted 0) (<= (ceil_div4 emitted) max_tok))
              (=> (= mode 0) (= emitted 0))
              (=> (and (= req_n 0) (= opt_n 0)) (= emitted 0))))))))

(define-fun obl_THM-ACT-06-FIXTURE-69 () Bool
  (and
    ; "Relevant skills:\n" (17) + "- Optional: a — b\n" (20) + "Load with load_skill(skill_id).\n" (32) = 69 bytes
    (= (frame_bytes 1 20 1) 69)
    (= (ceil_div4 69) 18)
    (= (emit_mode 0 1 20 1 17) 0)
    (= (emit_mode 0 1 20 1 18) 1)))

; The renderer's C0/C1 mapping is measured after visible escaping.
(define-fun escaped-codepoint-bytes ((code Int) (utf8-width Int)) Int
  (ite (or (= code 9) (= code 10) (= code 13)) 2
       (ite (or (< code 32) (and (<= 127 code) (<= code 159))) 6 utf8-width)))

(define-fun obl_THM-ACT-06-C1 () Bool
  (let ((line-bytes (+ 20 (escaped-codepoint-bytes 133 2) 1)))
    (and (= (frame_bytes 1 line-bytes 1) 76)
         (= (emit_mode 0 1 line-bytes 1 18) 0)
         (= (emit_mode 0 1 line-bytes 1 19) 1))))
