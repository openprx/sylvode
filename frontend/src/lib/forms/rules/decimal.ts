/**
 * Exact comparison of canonical decimal strings (`-?[0-9]+(\.[0-9]+)?`, any length); mirror of
 * `crates/sv-rules/src/decimal.rs`, used by CEL `decimal_cmp` and the `min`/`max` rules.
 */

interface Parts {
	negative: boolean;
	int: string;
	frac: string;
}

const CANONICAL = /^(-?)([0-9]+)(?:\.([0-9]+))?$/;

function parse(s: string): Parts | null {
	const m = CANONICAL.exec(s);
	if (!m) return null;
	return {
		negative: m[1] === '-',
		int: m[2].replace(/^0+/, ''),
		frac: (m[3] ?? '').replace(/0+$/, '')
	};
}

function cmp(a: string, b: string): -1 | 0 | 1 {
	return a < b ? -1 : a > b ? 1 : 0;
}

function compareMagnitude(a: Parts, b: Parts): -1 | 0 | 1 {
	if (a.int.length !== b.int.length) return a.int.length < b.int.length ? -1 : 1;
	return cmp(a.int, b.int) || cmp(a.frac, b.frac);
}

/** Compares two canonical decimals exactly; `null` when either is not canonical. */
export function compareCanonicalDecimal(a: string, b: string): -1 | 0 | 1 | null {
	const pa = parse(a);
	const pb = parse(b);
	if (!pa || !pb) return null;
	const aNeg = pa.negative && (pa.int !== '' || pa.frac !== '');
	const bNeg = pb.negative && (pb.int !== '' || pb.frac !== '');
	if (!aNeg && bNeg) return 1;
	if (aNeg && !bNeg) return -1;
	return aNeg ? compareMagnitude(pb, pa) : compareMagnitude(pa, pb);
}

export function isCanonicalDecimal(s: string): boolean {
	return CANONICAL.test(s);
}

export class DecimalOverflow extends Error {
	constructor() {
		super('decimal_overflow');
	}
}

const MAX_COEFFICIENT = (1n << 96n) - 1n;
function operand(value: string) {
	const parts = parse(value);
	if (!parts) throw new Error('invalid decimal');
	if (parts.int.length + parts.frac.length > 29 || parts.frac.length > 28)
		throw new DecimalOverflow();
	const magnitude = BigInt(parts.int + parts.frac || '0');
	if (magnitude > MAX_COEFFICIENT) throw new DecimalOverflow();
	return { n: parts.negative ? -magnitude : magnitude, scale: parts.frac.length };
}

/** Round a rational to the nearest representable decimal, with ties going to even. */
function decimalResult(n: bigint, d: bigint, scale: number): string {
	if (!d) throw new Error('division by zero');
	const sign = n < 0n !== d < 0n ? '-' : '';
	n = n < 0n ? -n : n;
	d = d < 0n ? -d : d;
	for (let s = scale; s >= 0; s--) {
		const scaled = n * 10n ** BigInt(s);
		const q = scaled / d;
		const twice = (scaled % d) * 2n;
		const rounded = q + (twice > d || (twice === d && q % 2n !== 0n) ? 1n : 0n);
		if (rounded > MAX_COEFFICIENT) continue;
		if (rounded === 0n) return '0';
		const digits = rounded.toString().padStart(s + 1, '0');
		return (
			sign +
			(s
				? (digits.slice(0, -s) + '.' + digits.slice(-s)).replace(/0+$/, '').replace(/\.$/, '')
				: digits)
		);
	}
	throw new DecimalOverflow();
}

export function decimalArithmetic(
	op: 'add' | 'sub' | 'mul' | 'div' | 'round',
	a: string,
	b: string | bigint
): string {
	const left = operand(a);
	const p = 10n ** BigInt(left.scale);
	if (typeof b === 'bigint') {
		if (op !== 'round' || b < 0n || b > 28n) throw new Error('invalid scale');
		return decimalResult(left.n, p, Number(b));
	}
	const right = operand(b);
	const q = 10n ** BigInt(right.scale);
	switch (op) {
		case 'add':
			return decimalResult(left.n * q + right.n * p, p * q, Math.max(left.scale, right.scale));
		case 'sub':
			return decimalResult(left.n * q - right.n * p, p * q, Math.max(left.scale, right.scale));
		case 'mul':
			return decimalResult(left.n * right.n, p * q, Math.min(28, left.scale + right.scale));
		case 'div':
			return decimalResult(left.n * q, p * right.n, 28);
		default:
			throw new Error('invalid decimal operation');
	}
}
