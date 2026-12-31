; Declarations and obligation definitions only for pinned walks, lexical preflight, and parsed patches.

(declare-datatype Operation ((discovery) (resource)))
(declare-datatype Kind ((registered_root) (verified_skill_dir) (directory) (regular_file) (symlink) (unknown)))
(declare-datatype Outcome ((ok) (escape_denied) (depth_exceeded)))

(declare-datatype FileView
  ((fs-view (entries (Array Int Int Int)) (live-parent (Array Int Int))
            (opened-id (Array Int Int)) (live-id (Array Int Int)) (kind (Array Int Kind))
            (mount (Array Int Int)))))
(declare-datatype Pins ((pinned (registered Int) (skill-dir Int))))
(declare-datatype Walk ((walk (handle Int) (depth Int) (opens Int) (outcome Outcome))))

(define-fun stable ((fs FileView) (h Int)) Bool
  (= (select (opened-id fs) h) (select (live-id fs) h)))

(define-fun select-anchor ((fs FileView) (pins Pins) (op Operation)) Walk
  (let ((h (ite (= op discovery) (registered pins) (skill-dir pins)))
        (expected (ite (= op discovery) registered_root verified_skill_dir)))
    (ite (and (>= h 0) (= (select (kind fs) h) expected) (stable fs h))
         (walk h 0 0 ok)
         (walk (- 1) 0 0 escape_denied))))

; The protected final view binds each opened object to its live parent and mount.
(define-fun open-component ((fs FileView) (parent Walk) (name Int) (expected Kind)) Walk
  (ite (not (= (outcome parent) ok))
       (walk (- 1) (depth parent) (opens parent) (outcome parent))
    (ite (>= (opens parent) 256)
         (walk (- 1) (depth parent) (opens parent) depth_exceeded)
      (let ((h (handle parent)))
        (let ((child (select (entries fs) h name)) (n (+ (opens parent) 1)))
          (ite (and (>= child 0) (= (select (kind fs) child) expected)
                    (= (select (live-parent fs) child) h)
                    (= (select (mount fs) child) (select (mount fs) h))
                    (stable fs child))
               (walk child (+ (depth parent) 1) n ok)
               (walk (- 1) (depth parent) n escape_denied)))))))

(define-fun resolve ((fs FileView) (pins Pins) (op Operation) (a Int) (b Int)) Walk
  (let ((parent (open-component fs (select-anchor fs pins op) a directory))
        (leaf-kind (ite (= op discovery) verified_skill_dir regular_file)))
    (open-component fs parent b leaf-kind)))

(define-fun read-handle ((res Walk) (requested Int)) Int
  (ite (and (= (outcome res) ok) (= requested (handle res))) requested (- 1)))

(define-fun read-contract
  ((fs FileView) (res Walk) (root Int) (root-kind Kind) (leaf-kind Kind)
   (first Int) (leaf Int) (requested Int)) Bool
  (let ((rooted
          (and (>= root 0) (>= first 0) (>= leaf 0)
               (= (select (kind fs) root) root-kind)
               (= (select (kind fs) first) directory) (= (select (kind fs) leaf) leaf-kind)
               (= (select (live-parent fs) first) root) (= (select (live-parent fs) leaf) first)
               (= (select (mount fs) root) (select (mount fs) first) (select (mount fs) leaf))
               (= (select (opened-id fs) root) (select (live-id fs) root))
               (= (select (opened-id fs) first) (select (live-id fs) first))
               (= (select (opened-id fs) leaf) (select (live-id fs) leaf)))))
    (and (= (outcome res) (ite rooted ok escape_denied))
         (= (handle res) (ite rooted leaf (- 1)))
         (=> rooted (and (= (opens res) 2) (= (depth res) 2)))
         (= (read-handle res requested) (ite (and rooted (= requested leaf)) leaf (- 1))))))

(define-fun obl_THM-PATH-01 () Bool
  (forall ((fs FileView) (pins Pins) (op Operation) (a Int) (b Int) (requested Int))
    (let ((root (ite (= op discovery) (registered pins) (skill-dir pins)))
          (root-kind (ite (= op discovery) registered_root verified_skill_dir))
          (leaf-kind (ite (= op discovery) verified_skill_dir regular_file)))
      (let ((first (select (entries fs) root a)))
        (read-contract fs (resolve fs pins op a b) root root-kind leaf-kind
                       first (select (entries fs) first b) requested)))))

(define-fun example-fs () FileView
  (let ((entries
          (store (store (store (store (store ((as const (Array Int Int Int)) (- 1)) 0 10 1)
                                       1 20 2) 2 10 3) 3 20 4) 1 30 5))
        (parents
          (store (store (store (store (store ((as const (Array Int Int)) (- 1)) 1 0)
                                       2 1) 3 2) 4 3) 5 1))
        (kinds (store (store (store (store (store (store ((as const (Array Int Kind)) unknown)
                             0 registered_root) 1 directory) 2 verified_skill_dir)
                             3 directory) 4 regular_file) 5 symlink))
        (ids (store (store (store (store (store (store ((as const (Array Int Int)) (- 1))
                           0 100) 1 101) 2 102) 3 103) 4 104) 5 105)))
    (fs-view entries parents ids ids kinds ((as const (Array Int Int)) 0))))

(define-fun obl_THM-PATH-01-READ () Bool
  (let ((discovered (resolve example-fs (pinned 0 2) discovery 10 20)))
    (let ((file (resolve example-fs (pinned 0 (handle discovered)) resource 10 20)))
      (and (= (read-handle discovered 2) 2)
           (= (read-handle file 4) 4)
           (= (read-handle file 3) (- 1))))))

; Expected syntax is the independent relative-token grammar used in the prefix relation.
(declare-datatype Token ((normal) (dot) (dotdot) (absolute) (nul) (drive) (unc) (stream) (device)))
(declare-datatype Prefix ((prefix (stack-depth Int) (scan-valid Bool))))

(define-fun bad-token ((k Token)) Bool
  (or (= k absolute) (= k nul) (= k drive) (= k unc) (= k stream) (= k device)))

(define-fun start-scan ((d Int)) Prefix (prefix d (>= d 0)))

(define-fun scan-component ((previous Prefix) (k Token)) Prefix
  (let ((d (stack-depth previous)))
    (let ((next (ite (= k normal) (+ d 1) (ite (= k dotdot) (- d 1) d))))
      (prefix next (and (scan-valid previous) (not (bad-token k)) (>= next 0))))))

(define-fun expected-prefix ((previous Prefix) (k Token)) Prefix
  (prefix (+ (stack-depth previous) (ite (= k normal) 1 0) (- (ite (= k dotdot) 1 0)))
          (and (scan-valid previous) (or (= k normal) (= k dot) (= k dotdot))
               (=> (= k dotdot) (> (stack-depth previous) 0)))))

; The base and preservation step cover all prefixes, including after a rejection.
(define-fun obl_THM-PATH-04-PREFIX () Bool
  (forall ((d Int) (valid Bool) (k Token))
    (let ((initial (start-scan d)) (previous (prefix d valid)))
      (let ((next (scan-component previous k)))
        (and (= initial (prefix d (>= d 0)))
             (=> (or (not valid) (>= d 0))
                 (and (= next (expected-prefix previous k))
                      (=> (scan-valid next) (>= (stack-depth next) 0)))))))))

(define-fun scan-target ((start Walk) (a Token) (b Token)) Prefix
  (scan-component (scan-component (start-scan (depth start)) a) b))

(define-fun open-after-scan
  ((fs FileView) (start Walk) (scan Prefix) (name Int) (expected Kind)) Walk
  (ite (scan-valid scan) (open-component fs start name expected)
       (walk (- 1) (depth start) (opens start) escape_denied)))

(define-fun scan-before-open
  ((fs FileView) (start Walk) (a Token) (b Token) (name Int) (expected Kind)) Walk
  (open-after-scan fs start (scan-target start a b) name expected))

(define-fun resume-link ((parent Walk) (link Walk)) Walk
  (walk (handle parent) (depth parent) (opens link) (outcome link)))

(define-fun expand-target ((fs FileView) (parent Walk) (link Walk) (a Token) (b Token)) Walk
  (let ((start (resume-link parent link)))
    (scan-before-open fs start a b 20 verified_skill_dir)))

(define-fun obl_THM-PATH-04-NO-IO () Bool
  (forall ((fs FileView) (start Walk) (d Int) (name Int) (expected Kind))
    (= (open-after-scan fs start (prefix d false) name expected)
       (walk (- 1) (depth start) (opens start) escape_denied))))

(define-fun obl_THM-PATH-04 () Bool
  (forall ((a Token) (b Token))
    (let ((anchor (select-anchor example-fs (pinned 0 2) discovery)))
      (let ((parent (open-component example-fs anchor 10 directory))
            (ext (scan-before-open example-fs anchor a b 10 directory)))
        (let ((link (open-component example-fs parent 30 symlink))
              (ext-valid (scan-valid (expected-prefix (expected-prefix (prefix 0 true) a) b)))
              (sym-valid (scan-valid (expected-prefix (expected-prefix (prefix (depth parent) true) a) b))))
          (let ((sym (expand-target example-fs parent link a b)))
            (and (= (depth anchor) 0) (= (opens anchor) 0)
                 (= (outcome link) ok) (= (opens link) (+ (opens parent) 1)) (= (depth parent) 1)
                 (= (outcome ext) (ite ext-valid ok escape_denied))
                 (= (opens ext) (ite ext-valid 1 0))
                 (= (outcome sym) (ite sym-valid ok escape_denied))
                 (= (opens sym) (+ (opens link) (ite sym-valid 1 0))))))))))

; A parsed map addresses entries by container, owner, and key.
; An empty payload sequence represents an absent entry.
(define-sort Document () (Array Int Int Int (Seq Int)))
(declare-datatype OwnedEntry ((owned-entry (container Int) (owner Int) (entry-key Int) (payload Int))))

(define-fun payloads ((doc Document) (entry OwnedEntry)) (Seq Int)
  (select doc (container entry) (owner entry) (entry-key entry)))

(define-fun put ((doc Document) (entry OwnedEntry) (value (Seq Int))) Document
  (store doc (container entry) (owner entry) (entry-key entry) value))

(define-fun apply-patch ((doc Document) (entry OwnedEntry)) Document
  (let ((before (payloads doc entry)) (value (seq.unit (payload entry))))
    (ite (= before (as seq.empty (Seq Int)))
         (put doc entry (seq.++ before value))
         (put doc entry value))))

(define-fun obl_THM-PATCH-01 () Bool
  (forall ((doc Document) (entry OwnedEntry) (neighbor OwnedEntry))
    (let ((once (apply-patch doc entry)) (absent (as seq.empty (Seq Int))))
      (and
        (=> (= (payloads doc entry) absent) (= (payloads once entry) (seq.unit (payload entry))))
        (=> (not (= (payloads doc entry) absent)) (= (payloads once entry) (seq.unit (payload entry))))
        (= (apply-patch once entry) once)
        (=> (or (not (= (container entry) (container neighbor)))
                (not (= (owner entry) (owner neighbor)))
                (not (= (entry-key entry) (entry-key neighbor))))
            (= (payloads once neighbor) (payloads doc neighbor)))))))
