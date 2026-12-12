//! # 复刻 JS 数值行为
//!
//! TS 侧取整全部走 `Math.round` / `Number.prototype.toFixed`，与 Rust 默认行为不同：
//!
//! - `Math.round` 平分时向 +∞ 取：`Math.round(-0.5)` 为 `-0`、`Math.round(2.5)` 为 `3`；
//!   Rust `f64::round` 远离零（`-1` / `3`）
//! - `toFixed` 按 double 的**精确十进制值**取舍，恰好平分时取较大的 n：
//!   `(0.125).toFixed(2)` 为 `"0.13"`；Rust `format!("{:.2}", 0.125)` 平分取偶得 `"0.12"`
//!
//! 对拍要求数值与展示文字逐位一致，凡 TS 用到这两个函数之处，Rust 一律调用本模块。

/// 精确展开 f64 所需的小数位上限：最小次正规数 5e-324 的精确十进制展开有 1074 位小数。
const EXACT_FRACTION_DIGITS: usize = 1100;

/// JS `Math.round`：取最接近的整数，平分时向 +∞；结果为 0 且输入为负时返回 `-0`。
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::js::js_round;
/// assert_eq!(js_round(2.5), 3.0);
/// assert!(js_round(-0.5).is_sign_negative());
/// ```
pub fn js_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let floor = x.floor();
    // 有限 double 的 x - floor(x) 是精确的：0.49999999999999994 不会被进成 1
    let rounded = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        rounded
    }
}

/// JS `Number.prototype.toFixed(digits)`。
///
/// # 参数
/// - `x`: 任意 f64
/// - `digits`: 小数位数，0..=100（与 JS 一致；超出 JS 会抛 RangeError）
///
/// # 行为
/// - 按 double 的精确十进制展开取舍；下一位 ≥ 5 即进位（精确展开下等价于「平分取较大 n」）
/// - 负数先取符号再对绝对值格式化：`(-0.001).toFixed(2)` 为 `"-0.00"`；`-0` 不带符号
/// - `|x| ≥ 1e21`、`NaN`、`±Infinity` 与 JS 一样退回 `String(x)`
/// - 实现：只有恰好平分（精确展开在第 `digits + 1` 位以 5 结尾）时走 1100 位精确展开，其余走 `format!` 快速路径（两路逐位一致，见性质测试）
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::js::js_to_fixed;
/// assert_eq!(js_to_fixed(0.125, 2), "0.13");
/// assert_eq!(js_to_fixed(1.005, 2), "1.00");
/// ```
pub fn js_to_fixed(x: f64, digits: usize) -> String {
    debug_assert!(digits <= 100, "JS toFixed 只接受 0..=100 位");
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() || x.abs() >= 1e21 {
        return js_number_to_string(x);
    }
    if fraction_digits(x) == digits + 1 {
        // 恰好平分：JS 取较大的 n，只有精确路径能复刻
        return js_to_fixed_exact(x, digits);
    }
    // 不可能平分：Rust `{:.N}` 按精确值正确舍入，与 JS 逐位相同；符号与 JS 一样后补（`-0` 不带符号）
    let body = format!("{:.*}", digits, x.abs());
    if x < 0.0 {
        format!("-{body}")
    } else {
        body
    }
}

/// `|x|` 精确十进制展开的小数位数：等于二进制小数位数（每个 2⁻ᵏ 恰好贡献 k 位、末位为 5）；整数（含 0）为 0
fn fraction_digits(x: f64) -> usize {
    let bits = x.abs().to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i64;
    let frac = bits & ((1u64 << 52) - 1);
    let (mantissa, exp) = if biased == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), biased - 1075)
    };
    if mantissa == 0 {
        return 0;
    }
    let lowest = exp + i64::from(mantissa.trailing_zeros());
    if lowest >= 0 {
        0
    } else {
        (-lowest) as usize
    }
}

/// 精确路径：展开到 1100 位小数，下一位 ≥ 5 即进位。只在 `x` 有限且 `|x| < 1e21` 时调用
fn js_to_fixed_exact(x: f64, digits: usize) -> String {
    let negative = x < 0.0;
    let exact = format!("{:.*}", EXACT_FRACTION_DIGITS, x.abs());
    let (int_part, frac_part) = exact.split_once('.').expect("精确展开必含小数点");
    let mut kept: Vec<u8> = int_part
        .bytes()
        .chain(frac_part.bytes().take(digits))
        .collect();
    if frac_part.as_bytes()[digits] >= b'5' {
        increment_decimal(&mut kept);
    }
    let int_len = kept.len() - digits;
    let mut out = String::with_capacity(kept.len() + 2);
    if negative {
        out.push('-');
    }
    out.push_str(std::str::from_utf8(&kept[..int_len]).expect("ASCII 数字"));
    if digits > 0 {
        out.push('.');
        out.push_str(std::str::from_utf8(&kept[int_len..]).expect("ASCII 数字"));
    }
    out
}

/// 十进制数字串末位加一（逢 9 进位，最高位溢出时前补 `1`）。
fn increment_decimal(digits: &mut Vec<u8>) {
    for d in digits.iter_mut().rev() {
        if *d == b'9' {
            *d = b'0';
        } else {
            *d += 1;
            return;
        }
    }
    digits.insert(0, b'1');
}

/// JS `Number(x.toFixed(digits))`：TS `roundStat` 与 laneFacts `round` 的口径。
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::js::js_fixed_num;
/// assert_eq!(js_fixed_num(7.5 - 0.88, 2), 6.62);
/// ```
pub fn js_fixed_num(x: f64, digits: usize) -> f64 {
    js_to_fixed(x, digits).parse().unwrap_or(f64::NAN)
}

/// JS `Math.hypot(a, b)`，逐位复刻 V8：按最大绝对值归一、Kahan 补偿求和、开方后乘回。
///
/// Rust `f64::hypot` 调平台 libm，不保证与 V8 逐位相同；朴素 `sqrt(a²+b²)` 在 `(3414, -7330)`
/// 这类点上与 V8 差 1 ulp。区域判定（`≤ 1000` 码）与距离取整在边界上会因此分叉，时间线几何一律用本函数。
///
/// # 行为（与 V8 `MathHypot` 同序）
/// - 任一参数为 ±Infinity → `Infinity`（先于 NaN 判断）
/// - 否则任一参数为 NaN → `NaN`
/// - 最大绝对值为 0 → `0`
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::js::js_hypot;
/// assert_eq!(js_hypot(3.0, 4.0), 5.0);
/// assert_eq!(js_hypot(3414.0, -7330.0), 8086.055651552246);
/// ```
pub fn js_hypot(a: f64, b: f64) -> f64 {
    let mut abs = [0.0_f64; 2];
    let mut one_arg_is_nan = false;
    let mut max = 0.0_f64;
    for (slot, value) in abs.iter_mut().zip([a, b]) {
        if value.is_nan() {
            one_arg_is_nan = true;
        } else {
            *slot = value.abs();
            if *slot > max {
                max = *slot;
            }
        }
    }
    if max == f64::INFINITY {
        return f64::INFINITY;
    }
    if one_arg_is_nan {
        return f64::NAN;
    }
    if max == 0.0 {
        return 0.0;
    }
    // Kahan 求和；先除以最大值防溢出（V8 原注释）
    let mut sum = 0.0_f64;
    let mut compensation = 0.0_f64;
    for v in abs {
        let n = v / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

/// JS `String(x)` 对整数值 double 的输出：`-0` 为 `"0"`，其余同十进制整数。
///
/// 时间线卡片文本里插值的数字全是整数值（`Math.round` 结果、`Math.floor` 后的分秒、计数），
/// 调试构建断言输入是 |x| < 2^53 的整数值。
pub fn js_int_string(x: f64) -> String {
    debug_assert!(
        x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0,
        "js_int_string 只接受安全整数值，收到 {x}"
    );
    format!("{}", x as i64)
}

/// JS `Array.prototype.sort` 比较器的返回值 → `Ordering`：负为 Less、正为 Greater、0 与 NaN 为 Equal。
///
/// TS 写法 `a - b || c - d` 对应 `js_sort_order(a - b).then_with(|| js_sort_order(c - d))`。
///
/// # 警告
/// 把 NaN 当 Equal 只有在 NaN 仅来自「等价键之间的 Inf−Inf」时才构成合法的全序预序。
/// Rust 1.81 起 `sort_by` 遇到非全序比较器可能 panic，调用方不得喂入任意 NaN。
pub fn js_sort_order(diff: f64) -> std::cmp::Ordering {
    diff.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
}

/// JS `String(x)` 在 `|x| ≥ 1e21` 与 ±Infinity 时的形式（`1e+21`、`-1.5e+21`、`Infinity`）。
fn js_number_to_string(x: f64) -> String {
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let s = format!("{x:e}");
    let (mantissa, exp) = s.split_once('e').expect("科学计数法必含 e");
    let exp: i32 = exp.parse().expect("指数为整数");
    let sign = if exp >= 0 { '+' } else { '-' };
    format!("{mantissa}e{sign}{}", exp.abs())
}

/// JS 正则 `\s` / `String.prototype.trim` 认的空白：Unicode White_Space 去掉 U+0085、加上 U+FEFF
pub fn js_is_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// JS `String.prototype.trim`
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::js::js_trim;
/// assert_eq!(js_trim("\u{feff} a \u{3000}"), "a");
/// assert_eq!(js_trim("\u{85}a"), "\u{85}a");
/// ```
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(js_is_space)
}

/// JS `String(x)`：模板字符串 `${x}` 与 `JSON.stringify` 的数字写法（最短往返位数；
/// `|x| ≥ 1e21` 与 `0 < |x| < 1e-6` 用科学计数法；`-0` 写 `0`）
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::js::js_num_string;
/// assert_eq!(js_num_string(7.0), "7");
/// assert_eq!(js_num_string(1e-7), "1e-7");
/// assert_eq!(js_num_string(1e21), "1e+21");
/// ```
pub fn js_num_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x == 0.0 {
        return "0".to_string();
    }
    let a = x.abs();
    if a.is_infinite() || a >= 1e21 {
        return js_number_to_string(x);
    }
    if a < 1e-6 {
        return format!("{x:e}");
    }
    format!("{x}")
}

/// JS `String.prototype.length`（UTF-16 码元数）
pub fn u16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// JS `mulberry32` 确定性伪随机数（3b-2 盲评与 3c-2 标签词库抽样共用）
///
/// TS 版本里 `a += 0x6d2b79f5` 在 double 上累加、位运算前取 int32，与 u32 回绕逐位相同。
#[derive(Debug, Clone)]
pub struct Mulberry32 {
    state: u32,
}

impl Mulberry32 {
    pub fn new(seed: u32) -> Self {
        Mulberry32 { state: seed }
    }

    /// 下一个 [0, 1) 随机数
    pub fn next_f64(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let s = self.state;
        let mut t = (s ^ (s >> 15)).wrapping_mul(1 | s);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_round_half_toward_positive_infinity() {
        assert_eq!(js_round(0.5), 1.0);
        assert_eq!(js_round(1.5), 2.0);
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-1.5), -1.0);
        assert_eq!(js_round(-2.5), -2.0);
    }

    #[test]
    fn should_keep_negative_zero_like_js() {
        for x in [-0.5, -0.4, -0.0, -1e-300] {
            let r = js_round(x);
            assert_eq!(r, 0.0, "x={x}");
            assert!(r.is_sign_negative(), "x={x} 应得 -0");
        }
        assert!(js_round(0.0).is_sign_positive());
        assert!(js_round(0.3).is_sign_positive());
    }

    #[test]
    fn should_not_round_up_largest_double_below_half() {
        assert_eq!(js_round(0.49999999999999994), 0.0);
        assert!(js_round(0.49999999999999994).is_sign_positive());
        assert!(js_round(-0.49999999999999994).is_sign_negative());
        assert_eq!(js_round(1.4999999999999998), 1.0);
    }

    #[test]
    fn should_keep_large_integers_and_non_finite() {
        assert_eq!(js_round(4503599627370497.0), 4503599627370497.0);
        assert!(js_round(f64::NAN).is_nan());
        assert_eq!(js_round(f64::INFINITY), f64::INFINITY);
    }

    #[test]
    fn should_round_exact_ties_up_in_to_fixed() {
        // Rust format! 平分取偶会给 "0.12" / "10.2" / "2"
        assert_eq!(js_to_fixed(0.125, 2), "0.13");
        assert_eq!(js_to_fixed(10.25, 1), "10.3");
        assert_eq!(js_to_fixed(2.5, 0), "3");
        assert_eq!(js_to_fixed(0.5, 0), "1");
        assert_eq!(js_to_fixed(1.5, 0), "2");
        assert_eq!(js_to_fixed(9.5, 0), "10");
        assert_eq!(js_to_fixed(-2.5, 0), "-3");
    }

    #[test]
    fn should_use_exact_binary_value_in_to_fixed() {
        // 期望值均为 node 实测
        assert_eq!(js_to_fixed(1.005, 2), "1.00");
        assert_eq!(js_to_fixed(1.45, 1), "1.4");
        assert_eq!(js_to_fixed(8.345, 2), "8.35");
        assert_eq!(js_to_fixed(9.995, 2), "9.99");
        assert_eq!(js_to_fixed(99.95, 1), "100.0");
        assert_eq!(js_to_fixed(0.045, 2), "0.04");
        assert_eq!(js_to_fixed(0.95, 1), "0.9");
        assert_eq!(js_to_fixed(-1.005, 2), "-1.00");
    }

    #[test]
    fn should_format_common_values() {
        assert_eq!(js_to_fixed(123.456, 1), "123.5");
        assert_eq!(js_to_fixed(1234.5678, 2), "1234.57");
        assert_eq!(js_to_fixed(25000.0 / 30.0, 1), "833.3");
        assert_eq!(js_to_fixed(0.0, 1), "0.0");
        assert_eq!(js_to_fixed(1e-7, 2), "0.00");
        assert_eq!(js_to_fixed(5e-324, 3), "0.000");
    }

    #[test]
    fn should_handle_signs_like_js() {
        assert_eq!(js_to_fixed(-0.001, 2), "-0.00");
        assert_eq!(js_to_fixed(-0.0, 2), "0.00");
    }

    #[test]
    fn should_fall_back_to_number_string_from_1e21() {
        assert_eq!(js_to_fixed(1e21, 2), "1e+21");
        assert_eq!(js_to_fixed(1.5e21, 1), "1.5e+21");
        assert_eq!(js_to_fixed(-1e21, 1), "-1e+21");
        assert_eq!(js_to_fixed(f64::NAN, 2), "NaN");
        assert_eq!(js_to_fixed(f64::INFINITY, 2), "Infinity");
    }

    #[test]
    fn should_parse_fixed_back_to_number() {
        assert_eq!(js_fixed_num(7.5 - 0.88, 2), 6.62);
        assert_eq!(js_fixed_num(32.5 - 20.3, 1), 12.2);
        assert_eq!(js_fixed_num(99.95, 1), 100.0);
        let neg_zero = js_fixed_num(-0.001, 2);
        assert_eq!(neg_zero, 0.0);
        assert!(neg_zero.is_sign_negative());
    }

    #[test]
    fn should_match_v8_hypot_bit_for_bit() {
        assert_eq!(js_hypot(3.0, 4.0), 5.0);
        assert_eq!(js_hypot(-1500.0, 2000.0), 2500.0);
        assert_eq!(js_hypot(866.0, 414.0), 959.8708246425662);
        assert_eq!(js_hypot(1234.5, 6789.25), 6900.572861183338);
        // node 24 实测：这两个点上朴素 sqrt(a²+b²) 与 V8 差 1 ulp
        assert_eq!(js_hypot(3414.0, -7330.0), 8086.055651552246);
        assert_eq!(js_hypot(-10074.0, -425.0), 10082.960924252358);
        assert_ne!(
            (3414.0_f64 * 3414.0 + 7330.0 * 7330.0).sqrt(),
            8086.055651552246
        );
    }

    #[test]
    fn should_handle_hypot_special_values() {
        assert_eq!(js_hypot(0.0, 0.0), 0.0);
        assert_eq!(js_hypot(-0.0, 0.0), 0.0);
        assert!(js_hypot(f64::NAN, 1.0).is_nan());
        // V8 先判无穷：有一个参数是 ±Infinity 时即便另一个是 NaN 也返回 Infinity
        assert_eq!(js_hypot(f64::NAN, f64::NEG_INFINITY), f64::INFINITY);
    }

    #[test]
    fn should_format_integer_valued_doubles_like_js() {
        assert_eq!(js_int_string(0.0), "0");
        assert_eq!(js_int_string(-0.0), "0");
        assert_eq!(js_int_string(-5.0), "-5");
        assert_eq!(js_int_string(1000.0), "1000");
    }

    #[test]
    fn should_map_js_comparator_results() {
        use std::cmp::Ordering;
        assert_eq!(js_sort_order(-1.0), Ordering::Less);
        assert_eq!(js_sort_order(2.5), Ordering::Greater);
        assert_eq!(js_sort_order(0.0), Ordering::Equal);
        assert_eq!(js_sort_order(-0.0), Ordering::Equal);
        // TS `a - b || c - d`：NaN 与 0 一样落到下一个键（加点卡 Infinity - Infinity）
        assert_eq!(js_sort_order(f64::NAN), Ordering::Equal);
        assert_eq!(
            js_sort_order(f64::INFINITY - f64::INFINITY),
            Ordering::Equal
        );
    }

    // ═════ 快速路径与精确路径的性质对拍 ═════

    /// 确定性 xorshift64*（不引依赖），性质测试用
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn assert_fast_eq_exact(x: f64, d: usize) {
        assert_eq!(
            js_to_fixed(x, d),
            js_to_fixed_exact(x, d),
            "x = {x:e}（bits {:#018x}），digits = {d}",
            x.to_bits()
        );
    }

    #[test]
    fn should_count_exact_fraction_digits() {
        assert_eq!(fraction_digits(1.0), 0);
        assert_eq!(fraction_digits(0.0), 0);
        assert_eq!(fraction_digits(0.5), 1);
        assert_eq!(fraction_digits(0.125), 3);
        assert_eq!(fraction_digits(-0.75), 2);
        // 0.1 的精确展开 0.1000000000000000055511151231257827021181583404541015625 有 55 位小数
        assert_eq!(fraction_digits(0.1), 55);
        assert_eq!(fraction_digits(5e-324), 1074);
        assert_eq!(fraction_digits(1e20), 0);
    }

    #[test]
    fn should_match_exact_path_on_random_bit_patterns() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut checked = 0;
        while checked < 30_000 {
            let x = f64::from_bits(rng.next());
            if !x.is_finite() || x.abs() >= 1e21 {
                continue;
            }
            assert_fast_eq_exact(x, rng.below(21) as usize);
            checked += 1;
        }
    }

    #[test]
    fn should_match_exact_path_on_dyadic_ties_and_neighbours() {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        let mut ties = 0;
        for f in 0..=30u32 {
            for _ in 0..300 {
                let k = rng.below(1 << 20) as f64;
                let sign = if rng.below(2) == 0 { 1.0 } else { -1.0 };
                let x = sign * k / f64::from(2u32.pow(f.min(30)));
                for d in f.saturating_sub(2)..=f + 1 {
                    let d = d as usize;
                    if d > 20 {
                        continue;
                    }
                    if fraction_digits(x) == d + 1 {
                        ties += 1;
                    }
                    assert_fast_eq_exact(x, d);
                }
            }
        }
        assert!(
            ties > 1000,
            "平分样本太少（{ties}），测试没有覆盖慢路径分支"
        );
    }

    #[test]
    fn should_match_exact_path_on_decimal_like_and_metric_like_values() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for _ in 0..30_000 {
            let k = rng.below(7) as i32;
            let x = rng.below(10_000_000) as f64 / 10f64.powi(k);
            assert_fast_eq_exact(x, rng.below(7) as usize);
            // 指标均值 / 标准差量级：±1e4，r4 口径
            let m = (rng.below(2_000_000_000) as f64 - 1e9) / 1e5;
            assert_fast_eq_exact(m, 4);
        }
    }

    #[test]
    fn js_num_string_matches_js_string_conversion() {
        for (x, s) in [
            (2.5, "2.5"),
            (7.0, "7"),
            (-0.0, "0"),
            (0.0, "0"),
            (0.1 + 0.2, "0.30000000000000004"),
            (3045.0, "3045"),
            (-1209.4, "-1209.4"),
            (1e21, "1e+21"),
            (1.5e22, "1.5e+22"),
            (1e20, "100000000000000000000"),
            (0.000001, "0.000001"),
            (1e-7, "1e-7"),
            (-1.5e-7, "-1.5e-7"),
            (5e-324, "5e-324"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
            (f64::NAN, "NaN"),
        ] {
            assert_eq!(js_num_string(x), s, "x={x}");
        }
    }

    #[test]
    fn js_trim_and_u16_len_follow_js() {
        assert_eq!(js_trim(" \t\u{a0}\u{3000}\u{feff}中\u{2028}"), "中");
        assert_eq!(js_trim("\u{85}x\u{85}"), "\u{85}x\u{85}");
        assert!(js_is_space('\u{feff}') && !js_is_space('\u{85}'));
        assert_eq!(u16_len("ab中"), 3);
        assert_eq!(u16_len("😀"), 2);
    }

    /// serde_json 需开 `float_roundtrip`，否则部分 17 位小数会差 1 ULP，与 JS `JSON.parse` 不一致
    #[test]
    fn json_decimals_parse_bit_exact_like_js() {
        for text in [
            "1.9696969696969697",
            "1.3333333333333335",
            "1.5297619047619047",
        ] {
            let want: f64 = text.parse().unwrap();
            let direct = serde_json::from_str::<f64>(text).unwrap();
            let value = serde_json::from_str::<serde_json::Value>(text)
                .unwrap()
                .as_f64()
                .unwrap();
            assert_eq!(direct.to_bits(), want.to_bits(), "{text}");
            assert_eq!(value.to_bits(), want.to_bits(), "{text}");
            assert_eq!(js_num_string(direct), text);
        }
    }

    #[test]
    fn mulberry32_matches_js_reference() {
        // node：mulberry32(20261107) 的前 4 个值；mulberry32(1) 的前 2 个（tagSuggest 版本同值）
        let mut r = Mulberry32::new(20_261_107);
        assert_eq!(r.next_f64(), 0.5752212475053966);
        assert_eq!(r.next_f64(), 0.9473166286479682);
        assert_eq!(r.next_f64(), 0.7246167063713074);
        assert_eq!(r.next_f64(), 0.7238236565608531);
        let mut r = Mulberry32::new(1);
        assert_eq!(r.next_f64(), 0.6270739405881613);
        assert_eq!(r.next_f64(), 0.002735721180215478);
        let mut r = Mulberry32::new(2_147_483_646);
        assert_eq!(r.next_f64(), 0.9936443585902452);
    }
}
