#!/usr/bin/env bash
# Permanent layer-rule check (R3). clippy.toml bans are only worth something if
# something notices when they stop biting, e.g. after a config edit. For each M0
# crate this copies the workspace to a temp dir (the working tree is never
# touched), appends probe snippets to the crate's lib.rs and
# asserts that compilation, Clippy or the purity scan fails with the expected diagnostic. A rejection with a
# different message (say a typo in the snippet) fails the check too. Controls
# must pass: a clean snippet everywhere, and std::fs in pm-journal (the one
# layer allowed to use it).
set -euo pipefail
cd "$(dirname "$0")/.."

tmp=$(mktemp -d)
# Match the canonical paths reported by Python and rustc (Darwin aliases /var).
tmp=$(cd "$tmp" && pwd -P)
trap 'rm -rf "$tmp"' EXIT
tar -cf - Cargo.toml Cargo.lock rust-toolchain.toml crates scripts | tar -xf - -C "$tmp"
# The injected Vec and String fixtures need alloc in the temporary pm-types crate.
printf '\nextern crate alloc;\n' >>"$tmp/crates/pm-types/src/lib.rs"
export CARGO_TARGET_DIR="$tmp/target"

# Refresh workspace package entries in the disposable copy.
(cd "$tmp" && cargo metadata --offline --format-version 1 >/dev/null)

rejected=0
controls=0
fail=0

# probe <crate> <expect: PASS | substring of the clippy diagnostic> <label> <snippet>
probe() {
    local crate=$1 expect=$2 label=$3 snippet=$4 checker=${5:-clippy}
    # The same std snippet reaches Clippy only in the journal.
    if [[ $crate != pm-journal && $expect == 'disallowed '*' `std::'* ]]; then
        expect=$missing_std
    fi
    if [[ $expect == "$missing_std" ]]; then
        # Separate modules let the original probe functions and types keep their names.
        printf 'pub mod case_%d { %s }\n' "$rejected" "$snippet" >>"$tmp/$crate.std.rs"
    fi
    local lib="$tmp/crates/$crate/src/lib.rs"
    cp "$lib" "$tmp/lib.orig"
    printf '\n%s\n' "$snippet" >>"$lib"
    local out rc=0
    if [[ $checker == purity ]]; then
        out=$("$tmp/scripts/check_core_purity.sh" 2>&1) || rc=$?
    elif [[ $checker == production-release ]]; then
        out=$(python3 "$tmp/scripts/check_production.py" --release "$crate" 2>&1) || rc=$?
    elif [[ $checker == production ]]; then
        out=$(python3 "$tmp/scripts/check_production.py" "$crate" 2>&1) || rc=$?
    elif [[ $checker == compile ]]; then
        out=$(cd "$tmp" && cargo check -p "$crate" --lib --locked 2>&1) || rc=$?
    elif [[ $checker == all-targets ]]; then
        out=$(cd "$tmp" && cargo clippy -p "$crate" --all-targets --locked -- -D warnings 2>&1) || rc=$?
    else
        out=$(cd "$tmp" && cargo clippy -p "$crate" --locked -- -D warnings 2>&1) || rc=$?
    fi
    cp "$tmp/lib.orig" "$lib"
    local errors diagnostic missing=''
    errors=$(grep -E '^error(\[E[0-9]+\])?:' <<<"$out" || true)
    while IFS= read -r diagnostic; do
        if [[ $errors != *"$diagnostic"* ]]; then
            missing=$diagnostic
            break
        fi
    done <<<"$expect"
    if [[ $expect == PASS ]]; then
        if ((rc == 0)); then
            controls=$((controls + 1))
            echo "ok   $crate  $label: accepted (control)"
        else
            fail=1
            echo "FAIL $crate  $label: control was rejected" >&2
            echo "$out" >&2
        fi
    elif ((rc != 0)) && [[ -z $missing ]]; then
        rejected=$((rejected + 1))
        echo "ok   $crate  $label: rejected"
    else
        fail=1
        echo "FAIL $crate  $label: expected $checker to fail with '${missing:-$expect}' (rc=$rc)" >&2
        echo "$out" >&2
    fi
}

missing_std='use of unresolved module or unlinked crate `std`'
unsafe_probe='pub fn probe(x: bool) { if x { unsafe { core::hint::unreachable_unchecked() } } }'
hash_probe='pub fn probe() -> usize { std::collections::HashMap::<u8, u8>::new().len() }'

# Both RandomState paths resolve to the same definition and Clippy rule.
type_probe() {
    probe "$crate" "disallowed type \`${2:-$1}\`" "$1" "pub struct P { pub x: $1 }"
}
method_probe() {
    probe "$crate" "disallowed method \`$1\`" "$1" "pub fn probe() { let _ = $1($2); }"
}

# The probe harness copies the workspace and exercises these specific M0 crates.
for crate in pm-types pm-codec pm-journal; do
    vec=alloc::vec::Vec
    if [[ $crate == pm-journal ]]; then vec=Vec; fi
    while IFS="|" read -r path params expr; do
        probe "$crate" "disallowed method \`$path\`" "$path" "pub fn f($params) { let _ = $expr; }"
    done <<METHODS
slice::split_at|a:&[u8],n:usize|a.split_at(n)
str::split_at|a:&str,n:usize|a.split_at(n)
slice::copy_from_slice|a:&mut[u8],b:&[u8]|a.copy_from_slice(b)
slice::swap|a:&mut[u8],n:usize|a.swap(0,n)
slice::chunks|a:&[u8],n:usize|a.chunks(n)
alloc::vec::Vec::remove|a:&mut $vec<u8>,n:usize|a.remove(n)
alloc::vec::Vec::insert|a:&mut $vec<u8>,n:usize|a.insert(n,0)
alloc::vec::Vec::drain|a:&mut $vec<u8>,n:usize|a.drain(..n)
alloc::vec::Vec::swap_remove|a:&mut $vec<u8>,n:usize|a.swap_remove(n)
core::iter::Iterator::step_by|n:usize|(0..9).step_by(n)
core::iter::Iterator::sum|a:&[u32]|a.iter().sum::<u32>()
core::iter::Iterator::product|a:&[u32]|a.iter().product::<u32>()
METHODS
    batch='pub fn slices(a:&mut [u8], b:&mut [u8], n:usize) {'
    expected=''
    for method in split_at_mut chunks_mut chunks_exact chunks_exact_mut rchunks rchunks_mut \
        rchunks_exact rchunks_exact_mut windows copy_within clone_from_slice swap_with_slice rotate_left rotate_right; do
        args=n
        case $method in
            copy_within) args='..n,n' ;;
            clone_from_slice|swap_with_slice) args=b ;;
        esac
        batch+="let _ = a.$method($args);"$'\n'
        expected+="disallowed method \`slice::$method\`"$'\n'
    done
    batch+="}
        pub fn split(s:&mut str,n:usize) { let _ = s.split_at_mut(n); }
        pub fn edit(v:&mut $vec<u8>,n:usize) { let _ = v.split_off(n); let _ = v.splice(..n, []); }"
    expected+='disallowed method `str::split_at_mut`
disallowed method `alloc::vec::Vec::split_off`
disallowed method `alloc::vec::Vec::splice`'
    probe "$crate" "$expected" sibling-methods "$batch"

    batch=''
    expected=''
    for ty in i8 u8 i16 u16 i32 u32 i64 u64 i128 u128 isize usize; do
        batch+="pub fn f_$ty(a:$ty,n:$ty,p:u32) {"
        for op in pow div_euclid rem_euclid wrapping_div wrapping_rem abs; do
            args=n
            if [[ $op == pow ]]; then args=p; fi
            if [[ $op == abs ]]; then
                [[ $ty == i* ]] || continue
                args=''
            fi
            batch+="let _ = a.$op($args);"$'\n'
            expected+="disallowed method \`$ty::$op\`"$'\n'
        done
        batch+='}'
    done
    probe "$crate" "${expected%$'\n'}" integer-methods "$batch"
    if [[ $crate == pm-journal ]]; then
        method_probe std::process::abort ''
        method_probe std::panic::resume_unwind 'Box::new(0u8)'
    fi
    for mac in assert assert_eq assert_ne debug_assert; do
        args=x
        if [[ $mac == assert_* ]]; then args='x,false'; fi
        probe "$crate" "disallowed macro \`core::$mac\`" "$mac" "pub fn f(x:bool) { $mac!($args); }"
    done
    probe "$crate" 'assertion in a function that returns `Result`' panic_in_result_fn \
        'pub fn f(x:bool)->Result<(),u8> { assert!(x); Ok(()) }'
    for op in '<<' '>>'; do
        probe "$crate" 'variable shift' "$op" "pub fn f(a:u32,n:u32)->u32 { a $op n }" production
    done
    probe "$crate" 'variable shift' borrowed-shift 'pub fn f(a:u32,n:&u32)->u32 { a << n }' production
    probe "$crate" 'variable shift' shift-pointer 'pub fn f(a:u32,n:u32)->u32 {
        let f:fn(u32,u32)->u32 = core::ops::Shl::shl; f(a,n) }' production
    probe "$crate" 'variable shift' shift-item 'fn call(f:fn(u32,u32)->u32,a:u32,n:u32)->u32 { f(a,n) }
        pub fn f(a:u32,n:u32)->u32 { call(core::ops::Shr::shr,a,n) }' production
    probe "$crate" PASS safe-operations 'pub fn f(a:&[u8],x:u32,n:u32,k:usize) {
        const BITS:u32 = 2;
        let _ = (a.split_at_checked(k), a.first_chunk::<4>(), a.get(..k),
                 x.checked_add(n), x.wrapping_add(n), x.rotate_right(n), x.saturating_sub(n),
                 x.wrapping_shl(n), x.rotate_left(n), x.checked_div(n), x.checked_shl(n), x.checked_shr(n), x << 3, x >> 3, x >> BITS);
    }' production
    attr='#![allow(clippy::indexing_slicing)]'
    indexing='pub fn f(a:&[u8],i:usize)->u8 { a[i] }'
    printf '%s\n%s\n' "$attr" "$indexing" > "$tmp/crates/$crate/src/sub.rs"
    probe "$crate" 'incompatible with previous forbid' module-allow 'pub mod sub;' production
    printf '%s\n' '#![allow(clippy::disallowed_methods)]' 'pub fn f(s:&str,n:usize) { let _ = s.split_at(n); }' > "$tmp/crates/$crate/src/sub.rs"
    probe "$crate" 'incompatible with previous forbid' module-allow-methods 'pub mod sub;' production
    rm "$tmp/crates/$crate/src/sub.rs"
    manifest="$tmp/crates/$crate/Cargo.toml"
    sed -i.bak '/^\[lints\]$/{N;d;}' "$manifest"
    probe "$crate" 'must inherit workspace lints' lint-inheritance '' production
    mv "$manifest.bak" "$manifest"
    probe "$crate" PASS test-allow "#[cfg(test)] mod tests { $attr
        #[allow(clippy::disallowed_macros)] #[test] fn check() { assert_eq!(f(&[1],0),1); }
        $indexing }" all-targets
    probe "$crate" PASS clean 'pub fn probe_clean() -> u8 { 1 }'
    probe "$crate" 'used `unwrap()` on an `Option` value' unwrap_used \
        'pub fn probe(x: Option<u8>) -> u8 { x.unwrap() }'
    probe "$crate" 'used `expect()` on an `Option` value' expect_used \
        'pub fn probe(x: Option<u8>) -> u8 { x.expect("missing") }'
    probe "$crate" 'indexing may panic' indexing_slicing \
        'pub fn probe(xs: &[u8]) -> u8 { xs[0] }'
    probe "$crate" '`panic` should not be present in production code' panic \
        'pub fn probe() { panic!("x"); }'
    probe "$crate" 'usage of the `unreachable!` macro' unreachable \
        'pub fn probe() -> u8 { unreachable!() }'
    probe "$crate" '`todo` should not be present in production code' todo \
        'pub fn probe() { todo!() }'
    probe "$crate" '`unimplemented` should not be present in production code' unimplemented \
        'pub fn probe() { unimplemented!() }'
    probe "$crate" 'arithmetic operation that can potentially result in unexpected side-effects' arithmetic_side_effects \
        'pub fn probe(x: u32, y: u32) -> u32 { x + y }'
    probe "$crate" 'casting `u64` to `u32` may truncate the value' cast_possible_truncation \
        'pub fn probe(x: u64) -> u32 { x as u32 }'
    probe "$crate" 'using a potentially dangerous silent `as` conversion' as_conversions \
        'pub fn probe(x: u64) -> u32 { x as u32 }'
    probe "$crate" 'indexing into a string may panic if the index is within a UTF-8 character' string_slice \
        'pub fn probe(s: &str) -> &str { &s[1..] }'
    probe "$crate" "disallowed type \`std::collections::HashMap\`" HashMap \
        "$hash_probe"
    probe "$crate" "disallowed type \`std::collections::HashSet\`" HashSet \
        'pub fn probe() -> usize { std::collections::HashSet::<u8>::new().len() }'
    probe "$crate" "disallowed method \`std::thread::spawn\`" thread-spawn \
        'pub fn probe() { let _ = std::thread::spawn(|| ()); }'
    probe "$crate" "disallowed method \`std::env::var\`" env-var \
        'pub fn probe() { let _ = std::env::var("X"); }'
    probe "$crate" "disallowed type \`std::net::TcpStream\`" net \
        'pub fn probe(s: std::net::TcpStream) { drop(s); }'
    probe "$crate" 'usage of an `unsafe` block' unsafe-block "$unsafe_probe"
    for ty in std::process::Command std::thread::Builder std::os::unix::net::{UnixStream,UnixListener,UnixDatagram}; do
        type_probe "$ty"
    done
    for ty in std::{hash,collections::hash_map}::RandomState; do
        type_probe "$ty" std::hash::RandomState
    done
    probe "$crate" 'disallowed type `std::net::ToSocketAddrs`' ToSocketAddrs 'pub fn probe<T: std::net::ToSocketAddrs>() {}'
    method_probe std::process::exit 0
    method_probe std::thread::scope '|_| ()'
    method_probe std::thread::sleep 'Default::default()'
    for method in args args_os vars vars_os current_dir; do method_probe "std::env::$method" ''; done
    method_probe std::env::set_var '"X", "Y"'
done

# Slice D has type-only crates. Exercise their inherited rules directly.
for crate in pm-oms pm-risk pm-ledger pm-reconcile; do
    probe "$crate" PASS clean ''
    probe "$crate" "$missing_std" clock 'pub fn f() { let _ = std::time::Instant::now(); }'
    probe "$crate" 'disallowed type `f64`' float-type 'pub struct Probe(pub f64);'
    probe "$crate" 'usage of an `unsafe` block' unsafe-block "$unsafe_probe"
done

# Establish a clean scan before injecting any constant so only the snippet can fail.
"$tmp/scripts/check_core_purity.sh"
for crate in pm-types pm-codec; do
    for ext in rs inc; do
        printf '%s\n' 'pub struct Outside;' > "$tmp/crates/$crate/x.$ext"
        snippet='#[cfg_attr(all(), path = "../x.rs")] pub mod x;'
        if [[ $ext == inc ]]; then snippet='macro_rules! m { ($i:ident) => { $i!("../x.inc"); } } m!(include);'; fi
        probe "$crate" 'compiled source outside src' "outside-$ext" "$snippet" production
        rm "$tmp/crates/$crate/x.$ext"
    done
    src="$tmp/crates/$crate/src"
    for ext in inc txt; do
        echo 'pub struct Helper;' > "$src/helper.$ext"
        probe "$crate" 'compiled source outside src' "outside-$ext-in-src" \
            "#[cfg_attr(all(), path = \"helper.$ext\")] pub mod helper;" production
        rm "$src/helper.$ext"
    done
    echo 'pub struct Helper;' > "$src/helper.inc"
    probe "$crate" 'compiled source outside src' include-inc-in-src \
        'macro_rules! m { ($i:ident) => { $i!("helper.inc"); } } m!(include);' production
    rm "$src/helper.inc"
    sub=$'sub\u2028'
    mkdir "$src/$sub"
    echo 'pub struct Outside;' > "$tmp/crates/$crate/outside.rs"
    probe "$crate" "compiled source outside src in $crate: $tmp/crates/$crate/outside.rs" outside-unicode \
        "#[cfg_attr(all(), path = \"$sub/../../outside.rs\")] pub mod helper;" production
    rm "$tmp/crates/$crate/outside.rs"
    rmdir "$src/$sub"
    for ty in f32 f64; do type_probe "$ty"; done
    probe "$crate" 'disallowed type `f64`' parse-float 'pub fn probe() { let _ = "1.5".parse::<f64>(); }'
    for method in read_dir metadata remove_dir_all create_dir symlink_metadata remove_dir canonicalize read_link; do method_probe "std::fs::$method" '"x"'; done
    for method in copy rename hard_link; do method_probe "std::fs::$method" '"x", "y"'; done
    for method in exists metadata is_file read_dir; do method_probe "std::path::Path::$method" 'std::path::Path::new("x")'; done
    type_probe std::fs::DirBuilder
    probe "$crate" "$missing_std" set_permissions 'pub fn probe() { let _ = std::fs::set_permissions::<&str>; }'
    probe "$crate" "$missing_std" stdin-read-line 'pub fn probe() { let _ = std::io::stdin().read_line(&mut alloc::string::String::new()); }'
    for method in env::temp_dir env::current_exe process::id thread::current process::abort; do
        method_probe "std::$method" ''
    done
    method_probe std::thread::park_timeout 'Default::default()'
    probe "$crate" 'cannot find macro `println` in this scope' println 'pub fn probe() { println!("x"); }'
    probe "$crate" 'disallowed float literal' float-comparison 'pub fn probe() -> bool { 1.5 > 0.5 }' purity
    probe "$crate" 'disallowed float literal' float-cast 'pub fn probe() -> u64 { let x = 2.5; x as u64 }' purity
    probe "$crate" 'disallowed extern crate' extern-std 'extern /* layer */ crate std as host;' purity
    probe "$crate" 'disallowed extern crate' extern-macro 'macro_rules! imp { ($c:ident) => { extern crate $c as host; } } imp!(std);' purity
    probe "$crate" 'disallowed include macro' include 'include!("helper.inc");' purity
    probe "$crate" 'disallowed path attribute' path '#[path = "foo.rs"] pub mod foo;' purity
    probe "$crate" 'could not find `HashMap` in `collections`' alloc-hashmap 'pub fn probe() { let _ = alloc::collections::HashMap::<u8, u8>::new(); }'
    probe "$crate" 'disallowed constant UNIX_EPOCH' epoch 'pub fn probe() { let _ = std::time::UNIX_EPOCH; }' purity
    probe "$crate" 'disallowed method `std::time::SystemTime::elapsed`' epoch-elapsed 'pub fn probe() { let _ = std::time::UNIX_EPOCH.elapsed(); }'
    probe "$crate" 'disallowed method `std::time::Instant::elapsed`' instant-elapsed 'pub fn probe(t: std::time::Instant) { let _ = t.elapsed(); }'
    probe "$crate" "floating-point arithmetic detected" float \
        'pub fn probe(a: u64) -> u64 { (a as f64 * 1.5) as u64 }'
    probe "$crate" "disallowed method \`std::time::Instant::now\`" instant-now \
        'pub fn probe() { let _ = std::time::Instant::now(); }'
    probe "$crate" "disallowed method \`std::fs::read\`" fs-read \
        'pub fn probe() { let _ = std::fs::read("x"); }'
    probe "$crate" PASS std-presence-control "extern crate std;
$(cat "$tmp/$crate.std.rs")" compile
done
for crate in pm-types pm-codec; do
    lib="$tmp/crates/$crate/src/lib.rs"
    sed -i.bak '/^#!\[no_std\]$/d' "$lib"
    for snippet in '/* #![no_std] */' '//! #![no_std]' 'const S: &str = "#![no_std]";' \
        'const S: &str = r#"#![no_std]"#;' 'macro_rules! m { () => { #![no_std] } }'; do
        probe "$crate" 'core src/lib.rs requires #![no_std]' "$snippet" "$snippet" purity
    done
    missing_attr='core src/lib.rs requires #![no_std]'
    probe "$crate" "$missing_attr" nested-comment '/* /* x */ #![no_std] */' purity
    probe "$crate" "$missing_attr" raw-inner-quote 'const S: &str = r#"a"b #![no_std]"#;' purity
    probe "$crate" "$missing_attr" char-quote "const C: char = '\"'; const S: &str = \"#![no_std]\";" purity
    chars="pub const A: [char; 2] = ['\x22','\"'];"
    probe "$crate" "$missing_attr" desync-no_std-decoy "$chars"' pub const S: &str = "
] #![no_std]
";' purity
    probe "$crate" "$missing_attr" desync-u-escape "pub const A: [char; 2] = ['\u{22}','\"'];"' pub const S: &str = "
] #![no_std]
";' purity
    probe "$crate" "$missing_attr" br-raw-inner-quote 'const S: &str = br#"a"b #![no_std]"#;' purity
    probe "$crate" "$missing_attr" cr-raw-inner-quote 'const S: &str = cr#"a"b #![no_std]"#;' purity
    macro='macro_rules! m { ($($t:tt)*) => {} }'
    probe "$crate" "$missing_attr" macro-paren-nostd "$macro m!(#![no_std]);" purity
    probe "$crate" "$missing_attr" macro-bracket-nostd "$macro m![#![no_std]];" purity
    cp "$lib" "$tmp/no_std_deleted.rs"
    sed -i '1i #!/usr/bin/env #![no_std]' "$lib"
    probe "$crate" 'disallowed shebang' shebang-decoy '' purity
    for variant in nbsp ideographic bom-nbsp; do
        case $variant in
            nbsp) prefix=$'#!\u00a0' ;;
            ideographic) prefix=$'#!\u3000' ;;
            bom-nbsp) prefix=$'\ufeff#!\u00a0' ;;
        esac
        { printf '%s[] #![no_std]\n' "$prefix"; cat "$tmp/no_std_deleted.rs"; } >"$lib"
        probe "$crate" 'disallowed shebang' "shebang-$variant" '' purity
    done
    mv "$tmp/no_std_deleted.rs" "$lib"
    sed -i '1i mod m { #![no_std] }' "$lib"
    probe "$crate" 'core src/lib.rs requires #![no_std]' 'mod m { #![no_std] }' '' purity
    mv "$lib.bak" "$lib"
    probe "$crate" 'disallowed extern crate' extern-lrm $'extern\u200ecrate std as host;' purity
    probe "$crate" 'disallowed include macro' include-lrm $'include_str\u200e!("helper.inc");' purity
    # A later quote closes the desynchronized scanner's string across the extern declaration.
    probe "$crate" 'disallowed extern crate' desync-hides-extern "$chars"' extern crate std as host; const END: &str = "";' purity
    sed -i.bak "/^#!\[no_std\]$/i #![forbid(unsafe_code)]" "$lib"
    probe "$crate" PASS forbid-before-nostd '' purity
    mv "$lib.bak" "$lib"
    # This control runs only the purity checker. rustc rejects items before an inner attribute.
    sed -i.bak "/^#!\[no_std\]$/i pub const OPEN: char = '{'; pub const CLOSE: char = '}';" "$lib"
    probe "$crate" PASS char-braces-before-nostd '' purity
    mv "$lib.bak" "$lib"
done
table="$tmp/scripts/layers.txt"
for suffix in '#c' $'\r'; do
    sed -i.bak "s/^pm-codec core$/&$suffix/" "$table"
    probe pm-codec 'invalid layer entry' malformed-layer 'extern crate std as host;' purity
    mv "$table.bak" "$table"
done
cp "$table" "$table.bak"
# Keep the dependency graph legal while removing every core. Leaving edge/sign
# consumers classified would reject their new program dependencies first.
sed -i -E "s/ (core|sign|stdio|edge)$/ program/" "$table"
probe pm-codec 'lists no core crate' empty-core-set 'pub fn unused() {}' purity
mv "$table.bak" "$table"
release_shift='#[cfg(not(debug_assertions))] pub fn f(a:u32,n:u32)->u32 { a << n }'
probe pm-codec PASS release-shift-in-debug "$release_shift" production
probe pm-codec 'variable shift' release-shift "$release_shift" production-release
probe pm-codec 'incompatible with previous forbid' release-allow \
    '#[cfg(not(debug_assertions))] #[allow(clippy::indexing_slicing)] pub fn f(xs:&[u8])->u8 { xs[0] }' production-release

probe pm-journal PASS fs-read-allowed 'pub fn probe() { let _ = std::fs::read("x"); }'

probe pm-codec PASS purity-tokens 'pub fn probe(t: ((u8, u8),)) { let _ = (0..2, t.0.1, 1_u8.count_ones(), r#"1.5"#); /* 2.5 */ }' purity
probe pm-codec PASS BTreeMap 'pub struct P(pub alloc::collections::BTreeMap<u8, u8>);'

# Require successful compilation after mutation so an unrelated error cannot
# masquerade as evidence that the removed rule caused the original rejection.
cd "$tmp"
sed -i.bak '/^unsafe_code = "forbid"$/d' Cargo.toml
for lib in crates/pm-{types,codec,journal}/src/lib.rs; do
    sed -i.bak '/^#!\[forbid(unsafe_code)\]$/d' "$lib"
done
probe pm-codec PASS unsafe-without-rule "$unsafe_probe"
mv Cargo.toml.bak Cargo.toml
for lib in crates/pm-{types,codec,journal}/src/lib.rs; do mv "$lib.bak" "$lib"; done
lib=crates/pm-codec/src/lib.rs
sed -i.bak '/^#!\[no_std\]$/d' "$lib"
probe pm-codec PASS HashMap-with-std "$hash_probe"
mv "$lib.bak" "$lib"
config=crates/pm-journal/clippy.toml
mv "$config" "$config.bak"
: >"$config"
probe pm-journal PASS HashMap-without-rule "$hash_probe"
mv "$config.bak" "$config"
if ((fail == 0)); then echo "self-test: probes depend on the rules"; fi

[[ $rejected == 340 && $controls == 26 ]] || { echo "unexpected counts: $rejected rejected, $controls controls" >&2; exit 1; }
echo "layer probes: $rejected rejected as expected, $controls controls accepted"
exit "$fail"
