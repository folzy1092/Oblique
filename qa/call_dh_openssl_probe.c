/* SPDX-License-Identifier: GPL-3.0-or-later
 * Offline synthetic proof only. Never link into Oblique's production code.
 * Public group: Telegram Desktop pinned MawGram 005e8da8 mtproto_dh_utils.cpp.
 * Actual secret exponentiation uses OpenSSL's explicit constant-time API.
 */
#ifndef OBLIQUE_CALL_DH_SYNTHETIC_PROBE
#error "Synthetic QA only"
#endif
#include <openssl/bn.h>
#include <openssl/crypto.h>
#include <openssl/evp.h>
#include <openssl/opensslv.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

enum { WIDTH = 256, DIGEST = 32 };
static const unsigned char public_prime[WIDTH] = {
    0xC7, 0x1C, 0xAE, 0xB9, 0xC6, 0xB1, 0xC9, 0x04, 0x8E, 0x6C, 0x52, 0x2F, 0x70, 0xF1, 0x3F, 0x73,
    0x98, 0x0D, 0x40, 0x23, 0x8E, 0x3E, 0x21, 0xC1, 0x49, 0x34, 0xD0, 0x37, 0x56, 0x3D, 0x93, 0x0F,
    0x48, 0x19, 0x8A, 0x0A, 0xA7, 0xC1, 0x40, 0x58, 0x22, 0x94, 0x93, 0xD2, 0x25, 0x30, 0xF4, 0xDB,
    0xFA, 0x33, 0x6F, 0x6E, 0x0A, 0xC9, 0x25, 0x13, 0x95, 0x43, 0xAE, 0xD4, 0x4C, 0xCE, 0x7C, 0x37,
    0x20, 0xFD, 0x51, 0xF6, 0x94, 0x58, 0x70, 0x5A, 0xC6, 0x8C, 0xD4, 0xFE, 0x6B, 0x6B, 0x13, 0xAB,
    0xDC, 0x97, 0x46, 0x51, 0x29, 0x69, 0x32, 0x84, 0x54, 0xF1, 0x8F, 0xAF, 0x8C, 0x59, 0x5F, 0x64,
    0x24, 0x77, 0xFE, 0x96, 0xBB, 0x2A, 0x94, 0x1D, 0x5B, 0xCD, 0x1D, 0x4A, 0xC8, 0xCC, 0x49, 0x88,
    0x07, 0x08, 0xFA, 0x9B, 0x37, 0x8E, 0x3C, 0x4F, 0x3A, 0x90, 0x60, 0xBE, 0xE6, 0x7C, 0xF9, 0xA4,
    0xA4, 0xA6, 0x95, 0x81, 0x10, 0x51, 0x90, 0x7E, 0x16, 0x27, 0x53, 0xB5, 0x6B, 0x0F, 0x6B, 0x41,
    0x0D, 0xBA, 0x74, 0xD8, 0xA8, 0x4B, 0x2A, 0x14, 0xB3, 0x14, 0x4E, 0x0E, 0xF1, 0x28, 0x47, 0x54,
    0xFD, 0x17, 0xED, 0x95, 0x0D, 0x59, 0x65, 0xB4, 0xB9, 0xDD, 0x46, 0x58, 0x2D, 0xB1, 0x17, 0x8D,
    0x16, 0x9C, 0x6B, 0xC4, 0x65, 0xB0, 0xD6, 0xFF, 0x9C, 0xA3, 0x92, 0x8F, 0xEF, 0x5B, 0x9A, 0xE4,
    0xE4, 0x18, 0xFC, 0x15, 0xE8, 0x3E, 0xBE, 0xA0, 0xF8, 0x7F, 0xA9, 0xFF, 0x5E, 0xED, 0x70, 0x05,
    0x0D, 0xED, 0x28, 0x49, 0xF4, 0x7B, 0xF9, 0x59, 0xD9, 0x56, 0x85, 0x0C, 0xE9, 0x29, 0x85, 0x1F,
    0x0D, 0x81, 0x15, 0xF6, 0x35, 0xB1, 0x05, 0xEE, 0x2E, 0x4E, 0x15, 0xD0, 0x4B, 0x24, 0x54, 0xBF,
    0x6F, 0x4F, 0xAD, 0xF0, 0x34, 0xB1, 0x04, 0x03, 0x11, 0x9C, 0xD8, 0xE3, 0xB9, 0x2F, 0xCC, 0x5B,
};
static int verified_group = 0;
typedef struct probe_secret {
    BIGNUM *exponent;
    uint32_t role;
} probe_secret;
typedef struct probe_key {
    unsigned char *bytes;
} probe_key;

/* No actual private values, prime, endpoint or digest output to logs. */
typedef struct probe_heap_diagnostic {
    unsigned int major, minor, patch;
    int initialized_before;
    int init_result;
    int initialized_after;
    int cleanup_result;
    int initialized_after_cleanup;
    int working_set_query; /* -1 failure, 0 not Windows, 1 success */
    size_t working_set_min, working_set_max;
    uint32_t working_set_error;
} probe_heap_diagnostic;

int probe_heap_begin(probe_heap_diagnostic *report) {
    if (!report) return 0;
    memset(report, 0, sizeof(*report));
    report->major = OPENSSL_version_major();
    report->minor = OPENSSL_version_minor();
    report->patch = OPENSSL_version_patch();
    report->initialized_before = CRYPTO_secure_malloc_initialized();
    report->initialized_after = report->initialized_before;
    report->init_result = -1; /* not attempted */
    report->cleanup_result = -1;
    report->initialized_after_cleanup = -1;
#ifdef _WIN32
    /* Read current-process limits only. They are NOT the exact available
     * VirtualLock quota and do not identify which guard/lock failed. */
    SIZE_T minimum = 0, maximum = 0;
    if (GetProcessWorkingSetSize(GetCurrentProcess(), &minimum, &maximum)) {
        report->working_set_query = 1;
        report->working_set_min = minimum;
        report->working_set_max = maximum;
    } else {
        report->working_set_query = -1;
        report->working_set_error = (uint32_t)GetLastError();
    }
#endif
    if (report->major != 3 || report->minor != 5 || report->patch != 10 ||
        report->initialized_before)
        return 0;
    /* Same strict 1 MiB heap and 32-byte minimum allocation as before. */
    report->init_result = CRYPTO_secure_malloc_init(1u << 20, 32);
    report->initialized_after = CRYPTO_secure_malloc_initialized();
    if (report->init_result != 1 || report->initialized_after != 1) {
        if (report->initialized_after) {
            report->cleanup_result = CRYPTO_secure_malloc_done();
            report->initialized_after_cleanup = CRYPTO_secure_malloc_initialized();
        }
        return 0;
    }
    return 1;
}
int probe_heap_end(void) {
    if (!CRYPTO_secure_malloc_initialized() || CRYPTO_secure_used() != 0) return 0;
    verified_group = 0;
    return CRYPTO_secure_malloc_done() == 1;
}
size_t probe_heap_used(void) { return CRYPTO_secure_used(); }

void probe_public_prime(unsigned char output[WIDTH]) {
    memcpy(output, public_prime, WIDTH);
}

int probe_group_valid(const unsigned char *bytes, size_t length, int g) {
    int ok = 0;
    BIGNUM *p = NULL, *q = NULL;
    BN_CTX *ctx = NULL;
    OSSL_LIB_CTX *libctx = NULL;
    if (!bytes || length != WIDTH || g != 3 ||
        CRYPTO_memcmp(bytes, public_prime, WIDTH) != 0) return 0;
    p = BN_bin2bn(bytes, WIDTH, NULL);
    q = BN_new();
    /* Isolate the primality check's public RNG context. The default
     * process context retains 512 bytes in its DRBG after BN_check_prime;
     * freeing an owned context must release even these public-check resources. */
    libctx = OSSL_LIB_CTX_new();
    ctx = libctx ? BN_CTX_new_ex(libctx) : NULL;
    if (!p || !q || !ctx || BN_num_bits(p) != 2048 || !BN_is_odd(p) ||
        BN_mod_word(p, 3) != 2 || !BN_copy(q, p) || !BN_sub_word(q, 1) ||
        !BN_rshift1(q, q)) goto done;
    ok = BN_check_prime(p, ctx, NULL) == 1 && BN_check_prime(q, ctx, NULL) == 1;
    if (ok && CRYPTO_secure_malloc_initialized()) verified_group = 1;
done:
    BN_free(q); BN_free(p); BN_CTX_free(ctx); OSSL_LIB_CTX_free(libctx);
    return ok;
}

/* Caller must have validated the fixed public group before use. */
static BIGNUM *fixed_public_group(void) { return BN_bin2bn(public_prime, WIDTH, NULL); }

static int element_valid_bn(const BIGNUM *x, const BIGNUM *p) {
    int ok = 0;
    BIGNUM *lower = BN_new(), *upper = BN_new();
    if (!lower || !upper || !BN_one(lower) || !BN_lshift(lower, lower, 1984) ||
        !BN_sub(upper, p, lower)) goto done;
    ok = !BN_is_negative(x) && BN_cmp(x, lower) > 0 && BN_cmp(x, upper) < 0;
done:
    BN_free(lower); BN_free(upper);
    return ok;
}

static BIGNUM *element(const unsigned char *data, size_t length, const BIGNUM *p) {
    if (!data || length == 0 || length > WIDTH || (length > 1 && data[0] == 0)) return NULL;
    BIGNUM *x = BN_bin2bn(data, (int)length, NULL);
    if (x && !element_valid_bn(x, p)) { BN_free(x); x = NULL; }
    return x;
}

int probe_element_valid(const unsigned char *data, size_t length) {
    BIGNUM *p = fixed_public_group();
    BIGNUM *x = p ? element(data, length, p) : NULL;
    int ok = x != NULL;
    BN_free(x); BN_free(p);
    return ok;
}

/* Deterministic reference inputs only. No exported arbitrary secret input. */
static int fixture_bytes(unsigned role, unsigned char *secure) {
    static const char caller[] = "Oblique synthetic DH fixture 2026-12-30:caller:0";
    static const char callee[] = "Oblique synthetic DH fixture 2026-12-30:callee:0";
    const char *label = role == 1 ? caller : role == 2 ? callee : NULL;
    if (!label || !secure || !CRYPTO_secure_allocated(secure)) return 0;
    EVP_MD_CTX *ctx = EVP_MD_CTX_new();
    int ok = ctx && EVP_DigestInit_ex(ctx, EVP_shake256(), NULL) == 1 &&
        EVP_DigestUpdate(ctx, label, strlen(label)) == 1 &&
        EVP_DigestFinalXOF(ctx, secure, WIDTH) == 1;
    EVP_MD_CTX_free(ctx);
    return ok;
}

static int digest_sha256(const unsigned char *data, size_t length, unsigned char out[DIGEST]) {
    unsigned int n = 0;
    return EVP_Digest(data, length, out, &n, EVP_sha256(), NULL) == 1 && n == DIGEST;
}

void probe_secret_free(probe_secret *s) {
    if (s) {
        BN_clear_free(s->exponent);
        OPENSSL_secure_clear_free(s, sizeof(*s));
    }
}

probe_secret *probe_generate(unsigned role, unsigned char *out, size_t cap, size_t *written) {
    probe_secret *s = NULL, *result = NULL;
    unsigned char *seed = NULL;
    BIGNUM *p = NULL, *g = NULL, *top = NULL, *pub = NULL;
    BN_CTX *ctx = NULL;
    if (!CRYPTO_secure_malloc_initialized() || !verified_group || !out || cap != WIDTH || !written ||
        (role != 1 && role != 2)) return NULL;
    *written = 0;
    s = OPENSSL_secure_zalloc(sizeof(*s));
    seed = OPENSSL_secure_zalloc(WIDTH);
    p = fixed_public_group(); g = BN_new(); top = BN_new(); pub = BN_new();
    ctx = BN_CTX_secure_new();
    if (!s || !seed || !p || !g || !top || !pub || !ctx ||
        !CRYPTO_secure_allocated(s) || !CRYPTO_secure_allocated(seed)) goto done;
    s->role = role;
    s->exponent = BN_secure_new();
    if (!s->exponent || !BN_get_flags(s->exponent, BN_FLG_SECURE) ||
        !fixture_bytes(role, seed) || !BN_bin2bn(seed, WIDTH, s->exponent) ||
        !BN_copy(top, p) || !BN_sub_word(top, 1)) goto done;
    BN_set_flags(s->exponent, BN_FLG_CONSTTIME);
    /* Fixed, public bit-length fixture contract; never used in production. */
    if (!BN_get_flags(s->exponent, BN_FLG_CONSTTIME) ||
        BN_num_bits(s->exponent) != 2048 ||
        BN_cmp(s->exponent, BN_value_one()) <= 0 ||
        BN_cmp(s->exponent, top) >= 0 || !BN_set_word(g, 3)) goto done;
    if (BN_mod_exp_mont_consttime(pub, g, s->exponent, p, ctx, NULL) != 1 ||
        !element_valid_bn(pub, p)) goto done;
    int n = BN_num_bytes(pub);
    if (n <= 0 || n > WIDTH || BN_bn2bin(pub, out) != n) goto done;
    *written = (size_t)n;
    result = s; s = NULL;
done:
    probe_secret_free(s);
    OPENSSL_secure_clear_free(seed, WIDTH);
    BN_free(p); BN_free(g); BN_free(top); BN_free(pub); BN_CTX_free(ctx);
    return result;
}

void probe_key_free(probe_key *k) {
    if (k) {
        OPENSSL_secure_clear_free(k->bytes, WIDTH);
        OPENSSL_secure_clear_free(k, sizeof(*k));
    }
}

/* One-shot derive. Always consumes and clears the private exponent.
 * Incoming commitment must bind the exact canonical caller bytes.
 * This is a synthetic cryptographic primitive probe, not the live protocol.
 */
probe_key *probe_derive(probe_secret *s, const unsigned char *peer, size_t length,
                       const unsigned char *commitment, size_t commitment_len) {
    BIGNUM *p = NULL, *x = NULL, *shared = NULL;
    BN_CTX *ctx = NULL;
    probe_key *k = NULL, *result = NULL;
    unsigned char hash[DIGEST] = {0};
    if (!s || !s->exponent) return NULL;
    if (!CRYPTO_secure_malloc_initialized() || !CRYPTO_secure_allocated(s) ||
        !BN_get_flags(s->exponent, BN_FLG_SECURE) ||
        !BN_get_flags(s->exponent, BN_FLG_CONSTTIME)) goto done;
    p = fixed_public_group();
    if (!p) goto done;
    x = element(peer, length, p);
    if (!x) goto done;
    if (s->role == 2) {
        if (!commitment || commitment_len != DIGEST ||
            !digest_sha256(peer, length, hash) ||
            CRYPTO_memcmp(hash, commitment, DIGEST) != 0) goto done;
    } else if (s->role != 1 || commitment || commitment_len != 0) goto done;
    shared = BN_secure_new();
    ctx = BN_CTX_secure_new();
    k = OPENSSL_secure_zalloc(sizeof(*k));
    if (!shared || !ctx || !k || !CRYPTO_secure_allocated(k) ||
        !BN_get_flags(shared, BN_FLG_SECURE)) goto done;
    k->bytes = OPENSSL_secure_zalloc(WIDTH);
    if (!k->bytes || !CRYPTO_secure_allocated(k->bytes)) goto done;
    if (BN_mod_exp_mont_consttime(shared, x, s->exponent, p, ctx, NULL) != 1 ||
        BN_bn2binpad(shared, k->bytes, WIDTH) != WIDTH) goto done;
    result = k; k = NULL;
done:
    BN_clear_free(s->exponent); s->exponent = NULL;
    BN_clear_free(shared); BN_free(p); BN_free(x); BN_CTX_free(ctx);
    probe_key_free(k);
    OPENSSL_cleanse(hash, sizeof(hash));
    return result;
}

int probe_commitment(const unsigned char *data, size_t length, unsigned char out[DIGEST]) {
    return data && out && length > 0 && length <= WIDTH &&
        digest_sha256(data, length, out);
}
int probe_keys_equal(const probe_key *a, const probe_key *b) {
    return a && b && a->bytes && b->bytes &&
        CRYPTO_secure_allocated(a->bytes) && CRYPTO_secure_allocated(b->bytes) &&
        CRYPTO_memcmp(a->bytes, b->bytes, WIDTH) == 0;
}
int probe_key_digest_matches(const probe_key *k, const unsigned char expected[DIGEST]) {
    unsigned char actual[DIGEST] = {0};
    int ok = k && k->bytes && expected && CRYPTO_secure_allocated(k->bytes) &&
        digest_sha256(k->bytes, WIDTH, actual) && CRYPTO_memcmp(actual, expected, DIGEST) == 0;
    OPENSSL_cleanse(actual, sizeof(actual));
    return ok;
}
int probe_fingerprint_matches(const probe_key *k, const unsigned char expected[8]) {
    unsigned char hash[20] = {0};
    unsigned int n = 0;
    int ok = k && k->bytes && expected && CRYPTO_secure_allocated(k->bytes) &&
        EVP_Digest(k->bytes, WIDTH, hash, &n, EVP_sha1(), NULL) == 1 &&
        n == 20 && CRYPTO_memcmp(hash + 12, expected, 8) == 0;
    OPENSSL_cleanse(hash, sizeof(hash));
    return ok;
}
int probe_visual_matches(const probe_key *k, const unsigned char *caller, size_t length,
                         const unsigned char expected[DIGEST]) {
    unsigned char hash[DIGEST] = {0};
    unsigned int n = 0;
    EVP_MD_CTX *ctx = EVP_MD_CTX_new();
    int ok = k && k->bytes && CRYPTO_secure_allocated(k->bytes) && caller &&
        length > 0 && length <= WIDTH && expected && ctx &&
        EVP_DigestInit_ex(ctx, EVP_sha256(), NULL) == 1 &&
        EVP_DigestUpdate(ctx, k->bytes, WIDTH) == 1 &&
        EVP_DigestUpdate(ctx, caller, length) == 1 &&
        EVP_DigestFinal_ex(ctx, hash, &n) == 1 && n == DIGEST &&
        CRYPTO_memcmp(hash, expected, DIGEST) == 0;
    EVP_MD_CTX_free(ctx);
    OPENSSL_cleanse(hash, sizeof(hash));
    return ok;
}
