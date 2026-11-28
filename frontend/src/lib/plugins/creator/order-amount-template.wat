;; Creator template guest for the sylvode.plugin.v1 ABI.
;; Same contract as docs/plugins/extension-example/guest.rs: read "quantity" and
;; "unit_price_cents" from the host JSON and return {"amount_cents":<product>}.
;; Build: wasm-tools parse order-amount-template.wat -o order-amount-template.wasm
(module
  (memory (export "memory") 1)
  ;; "quantity": at 1024 (11 bytes), "unit_price_cents": at 1040 (19), {"amount_cents": at 1088 (16)
  (data (i32.const 1024) "\"quantity\":")
  (data (i32.const 1040) "\"unit_price_cents\":")
  (data (i32.const 1088) "{\"amount_cents\":")

  (func (export "sylvode_plugin_abi_version") (result i32)
    (i32.const 1))

  (func $alloc (export "sylvode_alloc") (param $len i32) (result i32)
    (if (i32.or (i32.lt_s (local.get $len) (i32.const 1))
                (i32.gt_s (local.get $len) (i32.const 256)))
      (then (unreachable)))
    (i32.const 0))

  ;; Index of needle in memory[0..hay_len), or -1.
  (func $find (param $needle i32) (param $nlen i32) (param $hay i32) (result i32)
    (local $i i32)
    (local $j i32)
    (local $last i32)
    (if (i32.lt_u (local.get $hay) (local.get $nlen))
      (then (return (i32.const -1))))
    (local.set $last (i32.sub (local.get $hay) (local.get $nlen)))
    (loop $scan
      (local.set $j (i32.const 0))
      (block $mismatch
        (loop $cmp
          (if (i32.eq (local.get $j) (local.get $nlen))
            (then (return (local.get $i))))
          (if (i32.ne
                (i32.load8_u (i32.add (local.get $i) (local.get $j)))
                (i32.load8_u (i32.add (local.get $needle) (local.get $j))))
            (then (br $mismatch)))
          (local.set $j (i32.add (local.get $j) (i32.const 1)))
          (br $cmp))
      )
      (if (i32.eq (local.get $i) (local.get $last))
        (then (return (i32.const -1))))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br $scan))
    (unreachable))

  ;; Unsigned decimal at $at, within memory[0..$end). Traps when no digit is present.
  (func $parse (param $at i32) (param $end i32) (result i64)
    (local $value i64)
    (local $digit i32)
    (local $saw i32)
    (block $done
      (loop $digits
        (if (i32.ge_u (local.get $at) (local.get $end))
          (then (br $done)))
        (local.set $digit (i32.load8_u (local.get $at)))
        (if (i32.or (i32.lt_u (local.get $digit) (i32.const 48))
                    (i32.gt_u (local.get $digit) (i32.const 57)))
          (then (br $done)))
        (local.set $saw (i32.const 1))
        (local.set $value
          (i64.add
            (i64.mul (local.get $value) (i64.const 10))
            (i64.extend_i32_u (i32.sub (local.get $digit) (i32.const 48)))))
        (local.set $at (i32.add (local.get $at) (i32.const 1)))
        (br $digits)))
    (if (i32.eqz (local.get $saw))
      (then (unreachable)))
    (local.get $value))

  (func $field (param $needle i32) (param $nlen i32) (param $hay i32) (result i64)
    (local $at i32)
    (local.set $at (call $find (local.get $needle) (local.get $nlen) (local.get $hay)))
    (if (i32.lt_s (local.get $at) (i32.const 0))
      (then (unreachable)))
    (call $parse (i32.add (local.get $at) (local.get $nlen)) (local.get $hay)))

  (func (export "sylvode_invoke") (param $ptr i32) (param $len i32) (result i64)
    (local $cents i64)
    (local $cursor i32)
    (local $digits i32)
    (local $left i32)
    (local $right i32)
    (local $tmp i32)
    (local $out_len i32)
    (if (i32.ne (local.get $ptr) (call $alloc (local.get $len)))
      (then (unreachable)))
    (local.set $cents
      (i64.mul
        (call $field (i32.const 1024) (i32.const 11) (local.get $len))
        (call $field (i32.const 1040) (i32.const 19) (local.get $len))))
    ;; Output lives at 512, past the 256-byte input buffer.
    (local.set $cursor (i32.const 0))
    (loop $prefix
      (if (i32.lt_u (local.get $cursor) (i32.const 16))
        (then
          (i32.store8
            (i32.add (i32.const 512) (local.get $cursor))
            (i32.load8_u (i32.add (i32.const 1088) (local.get $cursor))))
          (local.set $cursor (i32.add (local.get $cursor) (i32.const 1)))
          (br $prefix))))
    (local.set $digits (i32.const 528))
    (local.set $cursor (local.get $digits))
    (loop $emit
      (i32.store8
        (local.get $cursor)
        (i32.add
          (i32.const 48)
          (i32.wrap_i64 (i64.rem_u (local.get $cents) (i64.const 10)))))
      (local.set $cursor (i32.add (local.get $cursor) (i32.const 1)))
      (local.set $cents (i64.div_u (local.get $cents) (i64.const 10)))
      (br_if $emit (i64.ne (local.get $cents) (i64.const 0))))
    (local.set $left (local.get $digits))
    (local.set $right (i32.sub (local.get $cursor) (i32.const 1)))
    (loop $rev
      (if (i32.lt_u (local.get $left) (local.get $right))
        (then
          (local.set $tmp (i32.load8_u (local.get $left)))
          (i32.store8 (local.get $left) (i32.load8_u (local.get $right)))
          (i32.store8 (local.get $right) (local.get $tmp))
          (local.set $left (i32.add (local.get $left) (i32.const 1)))
          (local.set $right (i32.sub (local.get $right) (i32.const 1)))
          (br $rev))))
    (i32.store8 (local.get $cursor) (i32.const 125))
    (local.set $out_len (i32.sub (i32.add (local.get $cursor) (i32.const 1)) (i32.const 512)))
    (i64.or
      (i64.shl (i64.const 512) (i64.const 32))
      (i64.extend_i32_u (local.get $out_len))))
)
