;; Dispatch a real work-item create with the input JSON as its catalogue request.
;; "before" waits into the admission margin. "after" spins after a successful write.
(component
  (import "sv:plugin/types@4.0.0" (instance $types
    (type $error (variant (case "denied" string) (case "not-found") (case "invalid" string)
                          (case "conflict" string) (case "limit" string) (case "unavailable")))
    (export "call-error" (type (eq $error)))))
  (alias export $types "call-error" (type $error))
  (import "sv:plugin/catalogue@4.0.0" (instance $catalogue
    (alias outer 1 $error (type $outer))
    (export "call-error" (type $e (eq $outer)))
    (export "call" (func (param "op" string) (param "request" string) (result (result string (error $e)))))))
  (import "sv:plugin/clock@4.0.0" (instance $clock (export "now-ms" (func (result u64)))))
  (core module $memory
    (memory (export "memory") 2)
    (global $next (mut i32) (i32.const 1024))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $address i32)
      (local.set $address (global.get $next))
      (global.set $next (i32.add (global.get $next) (local.get 3)))
      (local.get $address))
    (data (i32.const 64) "work_items.items.create"))
  (core instance $mem (instantiate $memory))
  (core func $call (canon lower (func $catalogue "call") (memory (core memory $mem "memory")) (realloc (core func $mem "realloc"))))
  (core func $now (canon lower (func $clock "now-ms")))
  (core module $guest
    (import "host" "call" (func $call (param i32 i32 i32 i32 i32)))
    (import "host" "now" (func $now (result i64)))
    (import "host" "memory" (memory 2))
    (func $spin (param $ms i64) (local $end i64)
      (local.set $end (i64.add (call $now) (local.get $ms)))
      (loop $wait (br_if $wait (i64.lt_u (call $now) (local.get $end)))))
    (func (export "run") (param $action i32) (param i32) (param $input i32) (param $size i32) (result i32)
      ;; "echo" exercises exact replay for legal JSON strings PostgreSQL cannot store directly.
      (if (i32.eq (i32.load8_u (local.get $action)) (i32.const 101))
        (then (i32.store (i32.const 4) (local.get $input))
              (i32.store (i32.const 8) (local.get $size))
              (return (i32.const 0))))
      (if (i32.eq (i32.load8_u (local.get $action)) (i32.const 98))
        (then (call $spin (i64.const 1850))))
      (call $call (i32.const 64) (i32.const 23) (local.get $input) (local.get $size) (i32.const 0))
      ;; A host error must never masquerade as a successful guest result.
      (if (i32.load8_u (i32.const 0)) (then unreachable))
      (if (i32.eq (i32.load8_u (local.get $action)) (i32.const 97))
        (then (call $spin (i64.const 2500))))
      (i32.const 0)))
  (core instance $i (instantiate $guest (with "host" (instance
      (export "call" (func $call)) (export "now" (func $now)) (export "memory" (memory $mem "memory"))))))
  (type $raw-error (record (field "code" string)))
  (export $action-error "action-error" (type $raw-error))
  (func $run (param "action" string) (param "input" string) (result (result string (error $action-error)))
    (canon lift (core func $i "run") (memory (core memory $mem "memory")) (realloc (core func $mem "realloc"))))
  (export "run" (func $run)))
