#include "ai_sub_core.h"

#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

static FILE *ai_fopen_utf8(const char *path, const char *mode)
{
    if (!path || !mode)
        return NULL;
#ifdef _WIN32
    int wlen = MultiByteToWideChar(CP_UTF8, 0, path, -1, NULL, 0);
    int mlen = MultiByteToWideChar(CP_UTF8, 0, mode, -1, NULL, 0);
    if (wlen <= 0 || mlen <= 0)
        return NULL;
    wchar_t *wpath = (wchar_t *)malloc((size_t)wlen * sizeof(wchar_t));
    wchar_t *wmode = (wchar_t *)malloc((size_t)mlen * sizeof(wchar_t));
    if (!wpath || !wmode) {
        free(wpath);
        free(wmode);
        return NULL;
    }
    MultiByteToWideChar(CP_UTF8, 0, path, -1, wpath, wlen);
    MultiByteToWideChar(CP_UTF8, 0, mode, -1, wmode, mlen);
    FILE *fp = _wfopen(wpath, wmode);
    free(wpath);
    free(wmode);
    return fp;
#else
    return fopen(path, mode);
#endif
}

static int ai_strcasecmp(const char *a, const char *b)
{
    while (*a && *b) {
        int ca = tolower((unsigned char)*a);
        int cb = tolower((unsigned char)*b);
        if (ca != cb)
            return ca - cb;
        a++;
        b++;
    }
    return tolower((unsigned char)*a) - tolower((unsigned char)*b);
}

/* ============================================================================
 * StrBuf helpers
 * ========================================================================== */

void sb_init(StrBuf *sb)
{
    sb->data = NULL;
    sb->len = 0;
    sb->cap = 0;
}

void sb_free(StrBuf *sb)
{
    free(sb->data);
    sb->data = NULL;
    sb->len = 0;
    sb->cap = 0;
}

static bool sb_reserve(StrBuf *sb, size_t extra)
{
    if (sb->len + extra + 1 <= sb->cap)
        return true;
    size_t ncap = sb->cap ? sb->cap * 2 : 256;
    while (ncap < sb->len + extra + 1)
        ncap *= 2;
    char *nd = (char *)realloc(sb->data, ncap);
    if (!nd)
        return false;
    sb->data = nd;
    sb->cap = ncap;
    return true;
}

bool sb_append(StrBuf *sb, const char *s, size_t n)
{
    if (n == 0) {
        if (!sb->data) {
            if (!sb_reserve(sb, 1))
                return false;
            sb->data[0] = '\0';
        }
        return true;
    }
    if (!sb_reserve(sb, n))
        return false;
    memcpy(sb->data + sb->len, s, n);
    sb->len += n;
    sb->data[sb->len] = '\0';
    return true;
}

bool sb_append_str(StrBuf *sb, const char *s)
{
    return s ? sb_append(sb, s, strlen(s)) : true;
}

bool sb_append_char(StrBuf *sb, char c)
{
    return sb_append(sb, &c, 1);
}

bool sb_append_json_escaped(StrBuf *sb, const char *s)
{
    if (!sb_append_char(sb, '"'))
        return false;
    for (const unsigned char *p = (const unsigned char *)(s ? s : ""); *p; p++) {
        switch (*p) {
        case '"':  if (!sb_append_str(sb, "\\\"")) return false; break;
        case '\\': if (!sb_append_str(sb, "\\\\")) return false; break;
        case '\b': if (!sb_append_str(sb, "\\b"))  return false; break;
        case '\f': if (!sb_append_str(sb, "\\f"))  return false; break;
        case '\n': if (!sb_append_str(sb, "\\n"))  return false; break;
        case '\r': if (!sb_append_str(sb, "\\r"))  return false; break;
        case '\t': if (!sb_append_str(sb, "\\t"))  return false; break;
        default:
            if (*p < 0x20) {
                char buf[8];
                snprintf(buf, sizeof(buf), "\\u%04x", (unsigned)*p);
                if (!sb_append_str(sb, buf)) return false;
            } else {
                if (!sb_append_char(sb, (char)*p)) return false;
            }
            break;
        }
    }
    return sb_append_char(sb, '"');
}

static char *xstrdup_n(const char *s, size_t n)
{
    char *r = (char *)malloc(n + 1);
    if (!r)
        return NULL;
    if (n > 0)
        memcpy(r, s, n);
    r[n] = '\0';
    return r;
}

static char *xstrdup(const char *s)
{
    return s ? xstrdup_n(s, strlen(s)) : NULL;
}

/* ============================================================================
 * Minimal JSON string/bool reader for config & OpenAI API responses
 * ========================================================================== */

static void append_utf8_cp(StrBuf *sb, uint32_t cp)
{
    if (cp < 0x80) {
        sb_append_char(sb, (char)cp);
    } else if (cp < 0x800) {
        sb_append_char(sb, (char)(0xC0 | (cp >> 6)));
        sb_append_char(sb, (char)(0x80 | (cp & 0x3F)));
    } else if (cp < 0x10000) {
        sb_append_char(sb, (char)(0xE0 | (cp >> 12)));
        sb_append_char(sb, (char)(0x80 | ((cp >> 6) & 0x3F)));
        sb_append_char(sb, (char)(0x80 | (cp & 0x3F)));
    } else if (cp <= 0x10FFFF) {
        sb_append_char(sb, (char)(0xF0 | (cp >> 18)));
        sb_append_char(sb, (char)(0x80 | ((cp >> 12) & 0x3F)));
        sb_append_char(sb, (char)(0x80 | ((cp >> 6) & 0x3F)));
        sb_append_char(sb, (char)(0x80 | (cp & 0x3F)));
    }
}

static int hex_val(char c)
{
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static bool parse_hex4(const char *p, uint32_t *out)
{
    uint32_t v = 0;
    for (int i = 0; i < 4; i++) {
        int d = hex_val(p[i]);
        if (d < 0) return false;
        v = (v << 4) | (uint32_t)d;
    }
    *out = v;
    return true;
}

/* Parse a JSON string starting at *pp (which must point to '"').
 * Advances *pp past the closing '"'. */
static bool json_parse_string(const char **pp, StrBuf *out)
{
    const char *p = *pp;
    if (*p != '"')
        return false;
    p++;
    while (*p && *p != '"') {
        if (*p == '\\') {
            p++;
            if (!*p) return false;
            switch (*p) {
            case '"':  sb_append_char(out, '"');  p++; break;
            case '\\': sb_append_char(out, '\\'); p++; break;
            case '/':  sb_append_char(out, '/');  p++; break;
            case 'b':  sb_append_char(out, '\b'); p++; break;
            case 'f':  sb_append_char(out, '\f'); p++; break;
            case 'n':  sb_append_char(out, '\n'); p++; break;
            case 'r':  sb_append_char(out, '\r'); p++; break;
            case 't':  sb_append_char(out, '\t'); p++; break;
            case 'u': {
                uint32_t u1 = 0;
                if (!parse_hex4(p + 1, &u1)) return false;
                p += 5;
                if (u1 >= 0xD800 && u1 <= 0xDBFF && p[0] == '\\' && p[1] == 'u') {
                    uint32_t u2 = 0;
                    if (parse_hex4(p + 2, &u2) && u2 >= 0xDC00 && u2 <= 0xDFFF) {
                        uint32_t cp = 0x10000 + ((u1 - 0xD800) << 10) + (u2 - 0xDC00);
                        append_utf8_cp(out, cp);
                        p += 6;
                        break;
                    }
                }
                append_utf8_cp(out, u1);
                break;
            }
            default:
                sb_append_char(out, *p);
                p++;
                break;
            }
        } else {
            sb_append_char(out, *p);
            p++;
        }
    }
    if (*p != '"')
        return false;
    *pp = p + 1;
    return true;
}

/* Find `"key":` in JSON text (skipping inside strings so values don't false-match). */
static const char *json_find_key(const char *json, const char *key)
{
    if (!json || !key)
        return NULL;
    size_t klen = strlen(key);
    const char *p = json;
    while (*p) {
        if (*p == '"') {
            const char *start = p + 1;
            const char *q = start;
            while (*q && *q != '"') {
                if (*q == '\\' && q[1]) q += 2;
                else q++;
            }
            if (*q == '"') {
                size_t slen = (size_t)(q - start);
                const char *after = q + 1;
                while (*after && (*after == ' ' || *after == '\t' || *after == '\r' || *after == '\n'))
                    after++;
                if (*after == ':' && slen == klen && memcmp(start, key, klen) == 0) {
                    after++;
                    while (*after && (*after == ' ' || *after == '\t' || *after == '\r' || *after == '\n'))
                        after++;
                    return after;
                }
                p = q + 1;
                continue;
            }
            break;
        }
        p++;
    }
    return NULL;
}

static bool json_get_string_field(const char *json, const char *key, char *dst, size_t dst_size)
{
    const char *val = json_find_key(json, key);
    if (!val || *val != '"')
        return false;
    StrBuf sb;
    sb_init(&sb);
    const char *p = val;
    bool ok = json_parse_string(&p, &sb);
    if (ok && dst && dst_size > 0) {
        size_t n = sb.len < dst_size - 1 ? sb.len : dst_size - 1;
        if (n > 0) memcpy(dst, sb.data, n);
        dst[n] = '\0';
    }
    sb_free(&sb);
    return ok;
}

static bool json_get_bool_field(const char *json, const char *key, bool *out)
{
    const char *val = json_find_key(json, key);
    if (!val)
        return false;
    if (strncmp(val, "true", 4) == 0) {
        *out = true;
        return true;
    }
    if (strncmp(val, "false", 5) == 0) {
        *out = false;
        return true;
    }
    return false;
}

/* ============================================================================
 * Config persistence (global memory)
 * ========================================================================== */

void ai_sub_config_defaults(AiSubConfig *cfg)
{
    memset(cfg, 0, sizeof(*cfg));
    snprintf(cfg->target_lang, sizeof(cfg->target_lang), "%s", "\xE7\xAE\x80\xE4\xBD\x93\xE4\xB8\xAD\xE6\x96\x87"); /* 简体中文 */
    cfg->custom_lang[0] = '\0';
    snprintf(cfg->output_mode, sizeof(cfg->output_mode), "%s", "pure");
    snprintf(cfg->api_base_url, sizeof(cfg->api_base_url), "%s", "https://api.openai.com/v1");
    cfg->api_key[0] = '\0';
    snprintf(cfg->model, sizeof(cfg->model), "%s", "gpt-4o-mini");
    snprintf(cfg->reasoning_effort, sizeof(cfg->reasoning_effort), "%s", "auto");
    cfg->use_proxy = false;
    cfg->save_next_to_video = false; /* default: temp cache dir */
    cfg->preserve_ass_styles = true;
}

const char *ai_sub_effective_target_lang(const AiSubConfig *cfg)
{
    if (strcmp(cfg->target_lang, "\xE8\x87\xAA\xE5\xAE\x9A\xE4\xB9\x89") == 0 && cfg->custom_lang[0]) /* 自定义 */
        return cfg->custom_lang;
    return cfg->target_lang[0] ? cfg->target_lang : "\xE7\xAE\x80\xE4\xBD\x93\xE4\xB8\xAD\xE6\x96\x87";
}

bool ai_sub_config_load(const char *path, AiSubConfig *cfg)
{
    ai_sub_config_defaults(cfg);
    if (!path || !path[0])
        return false;
    FILE *fp = ai_fopen_utf8(path, "rb");
    if (!fp)
        return false;
    fseek(fp, 0, SEEK_END);
    long sz = ftell(fp);
    if (sz <= 0 || sz > 1024 * 1024) {
        fclose(fp);
        return false;
    }
    fseek(fp, 0, SEEK_SET);
    char *buf = (char *)malloc((size_t)sz + 1);
    if (!buf) {
        fclose(fp);
        return false;
    }
    size_t nread = fread(buf, 1, (size_t)sz, fp);
    fclose(fp);
    buf[nread] = '\0';

    json_get_string_field(buf, "target_lang", cfg->target_lang, sizeof(cfg->target_lang));
    json_get_string_field(buf, "custom_lang", cfg->custom_lang, sizeof(cfg->custom_lang));
    json_get_string_field(buf, "output_mode", cfg->output_mode, sizeof(cfg->output_mode));
    json_get_string_field(buf, "api_base_url", cfg->api_base_url, sizeof(cfg->api_base_url));
    json_get_string_field(buf, "api_key", cfg->api_key, sizeof(cfg->api_key));
    json_get_string_field(buf, "model", cfg->model, sizeof(cfg->model));
    json_get_string_field(buf, "reasoning_effort", cfg->reasoning_effort, sizeof(cfg->reasoning_effort));
    json_get_bool_field(buf, "use_proxy", &cfg->use_proxy);
    json_get_bool_field(buf, "save_next_to_video", &cfg->save_next_to_video);
    json_get_bool_field(buf, "preserve_ass_styles", &cfg->preserve_ass_styles);

    free(buf);
    return true;
}

bool ai_sub_config_save(const char *path, const AiSubConfig *cfg)
{
    if (!path || !path[0] || !cfg)
        return false;
    StrBuf sb;
    sb_init(&sb);
    sb_append_str(&sb, "{\n  \"target_lang\": ");
    sb_append_json_escaped(&sb, cfg->target_lang);
    sb_append_str(&sb, ",\n  \"custom_lang\": ");
    sb_append_json_escaped(&sb, cfg->custom_lang);
    sb_append_str(&sb, ",\n  \"output_mode\": ");
    sb_append_json_escaped(&sb, cfg->output_mode);
    sb_append_str(&sb, ",\n  \"api_base_url\": ");
    sb_append_json_escaped(&sb, cfg->api_base_url);
    sb_append_str(&sb, ",\n  \"api_key\": ");
    sb_append_json_escaped(&sb, cfg->api_key);
    sb_append_str(&sb, ",\n  \"model\": ");
    sb_append_json_escaped(&sb, cfg->model);
    sb_append_str(&sb, ",\n  \"reasoning_effort\": ");
    sb_append_json_escaped(&sb, cfg->reasoning_effort[0] ? cfg->reasoning_effort : "auto");
    sb_append_str(&sb, ",\n  \"use_proxy\": ");
    sb_append_str(&sb, cfg->use_proxy ? "true" : "false");
    sb_append_str(&sb, ",\n  \"save_next_to_video\": ");
    sb_append_str(&sb, cfg->save_next_to_video ? "true" : "false");
    sb_append_str(&sb, ",\n  \"preserve_ass_styles\": ");
    sb_append_str(&sb, cfg->preserve_ass_styles ? "true" : "false");
    sb_append_str(&sb, "\n}\n");

    FILE *fp = ai_fopen_utf8(path, "wb");
    if (!fp) {
        sb_free(&sb);
        return false;
    }
    bool ok = fwrite(sb.data, 1, sb.len, fp) == sb.len;
    fclose(fp);
    sb_free(&sb);
    return ok;
}

/* ============================================================================
 * Subtitle parsing (SRT / VTT / ASS / SSA) & reconstruction
 * ========================================================================== */

void sub_doc_free(SubDoc *doc)
{
    if (!doc)
        return;
    free(doc->header);
    for (size_t i = 0; i < doc->count; i++) {
        free(doc->entries[i].prefix);
        free(doc->entries[i].leading_tags);
        free(doc->entries[i].orig_text);
        free(doc->entries[i].trans_text);
    }
    free(doc->entries);
    memset(doc, 0, sizeof(*doc));
}

static int64_t parse_timecode_ms(const char *s, size_t max_len)
{
    if (!s || max_len == 0)
        return 0;
    size_t i = 0;
    while (i < max_len && (s[i] == ' ' || s[i] == '\t'))
        i++;

    int64_t nums[3] = {0, 0, 0};
    int ncount = 0;
    while (i < max_len && ncount < 3) {
        if (!isdigit((unsigned char)s[i]))
            break;
        int64_t v = 0;
        while (i < max_len && isdigit((unsigned char)s[i])) {
            v = v * 10 + (s[i] - '0');
            i++;
        }
        nums[ncount++] = v;
        if (i < max_len && s[i] == ':')
            i++;
        else
            break;
    }

    int64_t frac_ms = 0;
    if (i < max_len && (s[i] == '.' || s[i] == ',')) {
        i++;
        int digits = 0;
        int64_t f = 0;
        while (i < max_len && isdigit((unsigned char)s[i]) && digits < 3) {
            f = f * 10 + (s[i] - '0');
            digits++;
            i++;
        }
        if (digits == 1) frac_ms = f * 100;
        else if (digits == 2) frac_ms = f * 10; /* ASS centiseconds */
        else frac_ms = f;
    }

    if (ncount == 3)
        return ((nums[0] * 3600 + nums[1] * 60 + nums[2]) * 1000) + frac_ms;
    if (ncount == 2)
        return ((nums[0] * 60 + nums[1]) * 1000) + frac_ms;
    if (ncount == 1)
        return nums[0] * 1000 + frac_ms;
    return 0;
}

static bool sub_doc_push(SubDoc *doc, int64_t start_ms, int64_t end_ms,
                         const char *prefix, const char *leading_tags,
                         const char *orig_text)
{
    if (doc->count == doc->cap) {
        size_t ncap = doc->cap ? doc->cap * 2 : 128;
        SubEntry *ne = (SubEntry *)realloc(doc->entries, ncap * sizeof(SubEntry));
        if (!ne)
            return false;
        doc->entries = ne;
        doc->cap = ncap;
    }
    SubEntry *e = &doc->entries[doc->count++];
    e->id = (int)doc->count;
    e->start_ms = start_ms;
    e->end_ms = end_ms > start_ms ? end_ms : start_ms;
    e->prefix = xstrdup(prefix ? prefix : "");
    e->leading_tags = leading_tags && leading_tags[0] ? xstrdup(leading_tags) : NULL;
    e->orig_text = xstrdup(orig_text ? orig_text : "");
    e->trans_text = NULL;
    return true;
}

static char *decode_utf16_to_utf8(const unsigned char *raw, size_t len, bool le)
{
    StrBuf sb;
    sb_init(&sb);
    size_t i = 2; /* skip BOM */
    while (i + 1 < len) {
        uint32_t u = le ? ((uint32_t)raw[i] | ((uint32_t)raw[i + 1] << 8))
                        : (((uint32_t)raw[i] << 8) | (uint32_t)raw[i + 1]);
        i += 2;
        if (u >= 0xD800 && u <= 0xDBFF && i + 1 < len) {
            uint32_t u2 = le ? ((uint32_t)raw[i] | ((uint32_t)raw[i + 1] << 8))
                             : (((uint32_t)raw[i] << 8) | (uint32_t)raw[i + 1]);
            if (u2 >= 0xDC00 && u2 <= 0xDFFF) {
                i += 2;
                u = 0x10000 + ((u - 0xD800) << 10) + (u2 - 0xDC00);
            }
        }
        append_utf8_cp(&sb, u);
    }
    return sb.data ? sb.data : xstrdup("");
}

/* Strip ASS override blocks `{...}` into plain text and extract leading tags */
static void extract_ass_text(const char *raw_text, char **leading_tags_out, char **plain_out)
{
    const char *p = raw_text;
    StrBuf lead;
    sb_init(&lead);
    while (*p == '{') {
        const char *end = strchr(p, '}');
        if (!end) break;
        sb_append(&lead, p, (size_t)(end - p + 1));
        p = end + 1;
    }

    StrBuf plain;
    sb_init(&plain);
    while (*p) {
        if (*p == '{') {
            const char *end = strchr(p, '}');
            if (end) {
                p = end + 1;
                continue;
            }
        }
        if (p[0] == '\\' && (p[1] == 'N' || p[1] == 'n')) {
            sb_append_char(&plain, '\n');
            p += 2;
        } else if (p[0] == '\\' && p[1] == 'h') {
            sb_append_char(&plain, ' ');
            p += 2;
        } else {
            sb_append_char(&plain, *p);
            p++;
        }
    }

    *leading_tags_out = lead.len > 0 ? lead.data : NULL;
    if (!*leading_tags_out) sb_free(&lead);
    *plain_out = plain.data ? plain.data : xstrdup("");
}

static bool is_whitespace_only_str(const char *s)
{
    for (; s && *s; s++) {
        if (!isspace((unsigned char)*s))
            return false;
    }
    return true;
}

static bool parse_ass_doc(const char *text, SubDoc *out)
{
    out->fmt = SUB_FMT_ASS;
    StrBuf hdr;
    sb_init(&hdr);
    bool in_events = false;
    bool seen_dialogue = false;

    const char *p = text;
    while (*p) {
        const char *eol = strchr(p, '\n');
        size_t len = eol ? (size_t)(eol - p) : strlen(p);
        size_t trimmed_len = len;
        while (trimmed_len > 0 && p[trimmed_len - 1] == '\r')
            trimmed_len--;

        if (trimmed_len >= 8 && strncmp(p, "[Events]", 8) == 0) {
            in_events = true;
            if (!seen_dialogue) {
                sb_append(&hdr, p, trimmed_len);
                sb_append_char(&hdr, '\n');
            }
        } else if (in_events && trimmed_len >= 9 && strncmp(p, "Dialogue:", 9) == 0) {
            seen_dialogue = true;
            /* Find 9th comma separating Effect and Text */
            const char *c = p;
            int commas = 0;
            while (c < p + trimmed_len && commas < 9) {
                if (*c == ',') commas++;
                c++;
            }
            if (commas == 9) {
                int64_t start_ms = 0, end_ms = 0;
                const char *c1 = (const char *)memchr(p, ',', (size_t)(c - p));
                if (c1 && c1 + 1 < c) {
                    const char *c2 = (const char *)memchr(c1 + 1, ',', (size_t)(c - (c1 + 1)));
                    if (c2) {
                        start_ms = parse_timecode_ms(c1 + 1, (size_t)(c2 - (c1 + 1)));
                        const char *c3 = (const char *)memchr(c2 + 1, ',', (size_t)(c - (c2 + 1)));
                        if (c3)
                            end_ms = parse_timecode_ms(c2 + 1, (size_t)(c3 - (c2 + 1)));
                    }
                }
                char *prefix = xstrdup_n(p, (size_t)(c - p));
                char *raw_body = xstrdup_n(c, (size_t)((p + trimmed_len) - c));
                char *lead = NULL;
                char *plain = NULL;
                extract_ass_text(raw_body, &lead, &plain);
                if (!is_whitespace_only_str(plain)) {
                    sub_doc_push(out, start_ms, end_ms, prefix, lead, plain);
                }
                free(prefix);
                free(raw_body);
                free(lead);
                free(plain);
            }
        } else if (!seen_dialogue) {
            sb_append(&hdr, p, trimmed_len);
            sb_append_char(&hdr, '\n');
        }

        p = eol ? eol + 1 : p + len;
    }

    out->header = hdr.data ? hdr.data : xstrdup("");
    return out->count > 0;
}

static bool parse_srt_or_vtt_doc(const char *text, bool is_vtt, SubDoc *out)
{
    out->fmt = is_vtt ? SUB_FMT_VTT : SUB_FMT_SRT;
    if (is_vtt)
        out->header = xstrdup("WEBVTT\n\n");

    const char *p = text;
    while (*p) {
        /* Skip blank lines */
        while (*p == '\r' || *p == '\n')
            p++;
        if (!*p)
            break;

        /* Read a cue block until blank line */
        const char *block_start = p;
        const char *ts_line = NULL;
        size_t ts_len = 0;
        StrBuf body;
        sb_init(&body);

        while (*p) {
            const char *eol = strchr(p, '\n');
            size_t len = eol ? (size_t)(eol - p) : strlen(p);
            size_t tlen = len;
            while (tlen > 0 && p[tlen - 1] == '\r')
                tlen--;

            if (tlen == 0) {
                p = eol ? eol + 1 : p + len;
                break;
            }

            if (!ts_line) {
                /* Check if this line has "-->" */
                const char *arrow = strstr(p, "-->");
                if (arrow && arrow < p + tlen) {
                    ts_line = p;
                    ts_len = tlen;
                }
            } else {
                if (body.len > 0)
                    sb_append_char(&body, '\n');
                /* Strip simple HTML tags like <i>, <b>, <font ...> */
                for (size_t k = 0; k < tlen; k++) {
                    if (p[k] == '<') {
                        const char *gt = (const char *)memchr(p + k, '>', tlen - k);
                        if (gt) {
                            k = (size_t)(gt - p);
                            continue;
                        }
                    }
                    sb_append_char(&body, p[k]);
                }
            }

            p = eol ? eol + 1 : p + len;
        }
        (void)block_start;

        if (ts_line && body.len > 0 && !is_whitespace_only_str(body.data)) {
            char *ts = xstrdup_n(ts_line, ts_len);
            int64_t start_ms = 0, end_ms = 0;
            const char *arrow = strstr(ts, "-->");
            if (arrow) {
                start_ms = parse_timecode_ms(ts, (size_t)(arrow - ts));
                end_ms = parse_timecode_ms(arrow + 3, strlen(arrow + 3));
            }
            sub_doc_push(out, start_ms, end_ms, ts, NULL, body.data);
            free(ts);
        }
        sb_free(&body);
    }

    return out->count > 0;
}

bool sub_doc_parse_buffer(const char *raw, size_t raw_len, const char *filename_hint, SubDoc *out)
{
    memset(out, 0, sizeof(*out));
    if (!raw || raw_len == 0)
        return false;

    char *owned = NULL;
    const char *text = raw;
    if (raw_len >= 3 && (unsigned char)raw[0] == 0xEF &&
        (unsigned char)raw[1] == 0xBB && (unsigned char)raw[2] == 0xBF) {
        owned = xstrdup_n(raw + 3, raw_len - 3);
        text = owned;
    } else if (raw_len >= 2 && (unsigned char)raw[0] == 0xFF && (unsigned char)raw[1] == 0xFE) {
        owned = decode_utf16_to_utf8((const unsigned char *)raw, raw_len, true);
        text = owned;
    } else if (raw_len >= 2 && (unsigned char)raw[0] == 0xFE && (unsigned char)raw[1] == 0xFF) {
        owned = decode_utf16_to_utf8((const unsigned char *)raw, raw_len, false);
        text = owned;
    } else {
        owned = xstrdup_n(raw, raw_len);
        text = owned;
    }

    bool is_ass = false;
    bool is_vtt = false;
    if (strstr(text, "[Events]") || strstr(text, "Dialogue:")) {
        is_ass = true;
    } else if (strncmp(text, "WEBVTT", 6) == 0) {
        is_vtt = true;
    } else if (filename_hint) {
        size_t fl = strlen(filename_hint);
        if (fl >= 4 && (ai_strcasecmp(filename_hint + fl - 4, ".ass") == 0 ||
                        ai_strcasecmp(filename_hint + fl - 4, ".ssa") == 0))
            is_ass = true;
        else if (fl >= 4 && ai_strcasecmp(filename_hint + fl - 4, ".vtt") == 0)
            is_vtt = true;
    }

    bool ok;
    if (is_ass)
        ok = parse_ass_doc(text, out);
    else
        ok = parse_srt_or_vtt_doc(text, is_vtt, out);

    free(owned);
    return ok;
}

static void write_ass_escaped_newlines(FILE *fp, const char *s)
{
    for (; s && *s; s++) {
        if (*s == '\r')
            continue;
        if (*s == '\n')
            fputs("\\N", fp);
        else
            fputc(*s, fp);
    }
}

bool sub_doc_write(const SubDoc *doc, const char *out_path, bool bilingual, bool preserve_ass_styles)
{
    if (!doc || !out_path || !out_path[0])
        return false;

    FILE *fp = ai_fopen_utf8(out_path, "wb");
    if (!fp)
        return false;

    /* UTF-8 BOM helps Windows tools & players recognize UTF-8 reliably */
    fwrite("\xEF\xBB\xBF", 1, 3, fp);

    if (doc->fmt == SUB_FMT_ASS) {
        if (preserve_ass_styles && doc->header && doc->header[0]) {
            fputs(doc->header, fp);
        } else {
            fputs("[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n"
                  "[V4+ Styles]\n"
                  "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n"
                  "Style: Default,Microsoft YaHei,54,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,2,1,2,30,30,36,1\n\n"
                  "[Events]\n"
                  "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n", fp);
        }

        for (size_t i = 0; i < doc->count; i++) {
            const SubEntry *e = &doc->entries[i];
            const char *tr = (e->trans_text && e->trans_text[0]) ? e->trans_text : e->orig_text;
            fputs(e->prefix, fp);
            if (preserve_ass_styles && e->leading_tags)
                fputs(e->leading_tags, fp);
            write_ass_escaped_newlines(fp, tr);
            if (bilingual && e->orig_text && e->orig_text[0] && strcmp(tr, e->orig_text) != 0) {
                fputs("\\N{\\fs36\\alpha&H40&}", fp);
                write_ass_escaped_newlines(fp, e->orig_text);
            }
            fputc('\n', fp);
        }
    } else {
        if (doc->fmt == SUB_FMT_VTT)
            fputs("WEBVTT\n\n", fp);
        for (size_t i = 0; i < doc->count; i++) {
            const SubEntry *e = &doc->entries[i];
            const char *tr = (e->trans_text && e->trans_text[0]) ? e->trans_text : e->orig_text;
            if (doc->fmt == SUB_FMT_SRT)
                fprintf(fp, "%zu\n", i + 1);
            fprintf(fp, "%s\n", e->prefix);
            fputs(tr, fp);
            if (bilingual && e->orig_text && e->orig_text[0] && strcmp(tr, e->orig_text) != 0) {
                fputc('\n', fp);
                fputs(e->orig_text, fp);
            }
            fputs("\n\n", fp);
        }
    }

    fclose(fp);
    return true;
}

/* ============================================================================
 * Simplified / Traditional Chinese script detection
 * ========================================================================== */

static const char *SC_MARKERS[] = {
    "\xE8\xBF\x99", "\xE4\xB8\xAA", "\xE4\xBB\xAC", "\xE8\xAF\xB4", "\xE4\xB8\xBA",
    "\xE6\x97\xB6", "\xE5\xAF\xB9", "\xE6\xB2\xA1", "\xE8\xBF\x98", "\xE4\xBB\x8E",
    "\xE7\x8E\xB0", "\xE6\xA0\xB7", "\xE7\xBB\x8F", "\xE8\xBF\x87", "\xE5\xBC\x80",
    "\xE5\x85\xB3", "\xE9\x97\xAE", "\xE9\xA2\x98", "\xE9\x95\xBF", "\xE8\xBF\x9B",
    "\xE5\x8A\xA8", "\xE8\xAE\xA9", "\xE7\xBB\x99", "\xE5\x90\xAC", "\xE8\xA7\x81",
    "\xE5\xBA\x94", "\xE8\xAF\xA5", "\xE8\xAF\x9D", "\xE8\xAF\xB7", "\xE8\xB0\xA2",
    "\xE6\xAC\xA2", "\xE9\x9A\xBE", "\xE5\xA4\xB4", "\xE5\x86\x99", "\xE8\xAE\xA4",
    "\xE8\xAF\x86", "\xE8\xAE\xB0", "\xE9\x80\x89", "\xE4\xB8\x9C", "\xE8\xBD\xA6",
    "\xE9\x97\xA8", "\xE9\x97\xB4", "\xE6\x97\xA0", "\xE7\x88\xB1", "\xE4\xBA\xB2",
    "\xE8\xAF\xAD", "\xE7\xAE\x80", "\xE8\x99\xBD", "\xE9\x94\x99", "\xE6\x9C\xBA",
    "\xE4\xB9\x88", "\xE5\x90\x97", "\xE8\xB0\x81", "\xE5\xB8\xAE", "\xE7\xA1\xAE",
    NULL
};

static const char *TC_MARKERS[] = {
    "\xE9\x80\x99", "\xE5\x80\x8B", "\xE5\x80\x91", "\xE8\xAA\xAA", "\xE7\x82\xBA",
    "\xE6\x99\x82", "\xE5\xB0\x8D", "\xE6\xB2\x92", "\xE9\x82\x84", "\xE5\xBE\x9E",
    "\xE7\x8F\xBE", "\xE6\xA8\xA3", "\xE7\xB6\x93", "\xE9\x81\x8E", "\xE9\x96\x8B",
    "\xE9\x97\x9C", "\xE5\x95\x8F", "\xE9\xA1\x8C", "\xE9\x95\xB7", "\xE9\x80\xB2",
    "\xE5\x8B\x95", "\xE8\xAE\x93", "\xE7\xB5\xA6", "\xE8\x81\xBD", "\xE8\xA6\x8B",
    "\xE6\x87\x89", "\xE8\xA9\xB2", "\xE8\xA9\xB1", "\xE8\xAB\x8B", "\xE8\xAC\x9D",
    "\xE6\xAD\xA1", "\xE9\x9B\xA3", "\xE9\xA0\xAD", "\xE5\xAF\xAB", "\xE8\xAA\x8D",
    "\xE8\xAD\x98", "\xE8\xA8\x98", "\xE9\x81\xB8", "\xE6\x9D\xB1", "\xE8\xBB\x8A",
    "\xE9\x96\x80", "\xE9\x96\x93", "\xE7\x84\xA1", "\xE6\x84\x9B", "\xE8\xA6\xAA",
    "\xE8\xAA\x9E", "\xE7\xB0\xA1", "\xE9\x9B\x96", "\xE9\x8C\xAF", "\xE6\xA9\x9F",
    "\xE9\xBA\xBC", "\xE5\x97\x8E", "\xE8\xAA\xB0", "\xE5\xB9\xAB", "\xE7\xA2\xBA",
    NULL
};

static bool match_3byte_set(const char *p, const char **set)
{
    for (size_t i = 0; set[i]; i++) {
        if (p[0] == set[i][0] && p[1] == set[i][1] && p[2] == set[i][2])
            return true;
    }
    return false;
}

ZhScript ai_sub_detect_zh_script(const SubDoc *doc)
{
    if (!doc || doc->count == 0)
        return ZH_SCRIPT_UNKNOWN;

    size_t sc = 0, tc = 0, cjk = 0, kana = 0, latin = 0;
    size_t limit = doc->count < 200 ? doc->count : 200;

    for (size_t idx = 0; idx < limit; idx++) {
        const unsigned char *p = (const unsigned char *)doc->entries[idx].orig_text;
        while (*p) {
            if (*p < 0x80) {
                if ((*p >= 'A' && *p <= 'Z') || (*p >= 'a' && *p <= 'z'))
                    latin++;
                p++;
            } else if (*p >= 0xE0 && *p <= 0xEF && p[1] && p[2]) {
                uint32_t cp = ((uint32_t)(p[0] - 0xE0) << 12) |
                              ((uint32_t)(p[1] - 0x80) << 6) |
                              (uint32_t)(p[2] - 0x80);
                if (cp >= 0x4E00 && cp <= 0x9FFF) {
                    cjk++;
                    if (match_3byte_set((const char *)p, SC_MARKERS))
                        sc++;
                    else if (match_3byte_set((const char *)p, TC_MARKERS))
                        tc++;
                } else if ((cp >= 0x3040 && cp <= 0x30FF)) {
                    kana++;
                }
                p += 3;
            } else if (*p >= 0xC2 && *p <= 0xDF && p[1]) {
                p += 2;
            } else if (*p >= 0xF0 && *p <= 0xF4 && p[1] && p[2] && p[3]) {
                p += 4;
            } else {
                p++;
            }
        }
    }

    if (kana >= 10 && sc < 2 && tc < 2)
        return ZH_SCRIPT_OTHER;
    if (sc >= 2 && sc * 2 >= tc * 3)
        return ZH_SCRIPT_SIMPLIFIED;
    if (tc >= 2 && tc * 2 >= sc * 3)
        return ZH_SCRIPT_TRADITIONAL;
    if (latin >= 30 && cjk < 5)
        return ZH_SCRIPT_OTHER;
    return ZH_SCRIPT_UNKNOWN;
}

/* ============================================================================
 * OpenCC Maximal Forward Matching Dictionary Engine (Zero-API S2T / T2S)
 * ========================================================================== */

typedef struct {
    char *key;
    char *val;
    uint64_t hash;
} DictSlot;

struct OpenccDict {
    DictSlot *slots;
    size_t cap;
    size_t count;
    size_t max_key_bytes;
};

static uint64_t fnv1a_hash(const char *s, size_t n)
{
    uint64_t h = 14695981039346656037ULL;
    for (size_t i = 0; i < n; i++) {
        h ^= (unsigned char)s[i];
        h *= 1099511628211ULL;
    }
    return h ? h : 1;
}

OpenccDict *opencc_dict_create(void)
{
    OpenccDict *d = (OpenccDict *)calloc(1, sizeof(OpenccDict));
    if (!d) return NULL;
    d->cap = 16384;
    d->slots = (DictSlot *)calloc(d->cap, sizeof(DictSlot));
    if (!d->slots) {
        free(d);
        return NULL;
    }
    return d;
}

void opencc_dict_free(OpenccDict *dict)
{
    if (!dict) return;
    for (size_t i = 0; i < dict->cap; i++) {
        free(dict->slots[i].key);
        free(dict->slots[i].val);
    }
    free(dict->slots);
    free(dict);
}

static bool opencc_dict_grow(OpenccDict *dict)
{
    size_t ncap = dict->cap * 2;
    DictSlot *ns = (DictSlot *)calloc(ncap, sizeof(DictSlot));
    if (!ns) return false;
    size_t mask = ncap - 1;
    for (size_t i = 0; i < dict->cap; i++) {
        if (dict->slots[i].key) {
            size_t idx = (size_t)(dict->slots[i].hash & mask);
            while (ns[idx].key) idx = (idx + 1) & mask;
            ns[idx] = dict->slots[i];
        }
    }
    free(dict->slots);
    dict->slots = ns;
    dict->cap = ncap;
    return true;
}

static bool opencc_dict_put(OpenccDict *dict, const char *key, size_t klen,
                            const char *val, size_t vlen)
{
    if (klen == 0 || vlen == 0)
        return true;
    if ((dict->count + 1) * 10 >= dict->cap * 7) {
        if (!opencc_dict_grow(dict))
            return false;
    }
    uint64_t h = fnv1a_hash(key, klen);
    size_t mask = dict->cap - 1;
    size_t idx = (size_t)(h & mask);
    while (dict->slots[idx].key) {
        if (dict->slots[idx].hash == h &&
            strlen(dict->slots[idx].key) == klen &&
            memcmp(dict->slots[idx].key, key, klen) == 0) {
            /* Keep earlier phrase entry if already present (Phrases loaded before Characters) */
            return true;
        }
        idx = (idx + 1) & mask;
    }
    dict->slots[idx].key = xstrdup_n(key, klen);
    dict->slots[idx].val = xstrdup_n(val, vlen);
    dict->slots[idx].hash = h;
    dict->count++;
    if (klen > dict->max_key_bytes)
        dict->max_key_bytes = klen;
    return true;
}

static const char *opencc_dict_get(const OpenccDict *dict, const char *key, size_t klen)
{
    if (!dict || dict->count == 0 || klen == 0)
        return NULL;
    uint64_t h = fnv1a_hash(key, klen);
    size_t mask = dict->cap - 1;
    size_t idx = (size_t)(h & mask);
    while (dict->slots[idx].key) {
        if (dict->slots[idx].hash == h &&
            strlen(dict->slots[idx].key) == klen &&
            memcmp(dict->slots[idx].key, key, klen) == 0) {
            return dict->slots[idx].val;
        }
        idx = (idx + 1) & mask;
    }
    return NULL;
}

/* OpenCC .txt dictionary format: "key\tval1 val2 ..." (first candidate is standard default) */
bool opencc_dict_load_file(OpenccDict *dict, const char *path)
{
    if (!dict || !path)
        return false;
    FILE *fp = ai_fopen_utf8(path, "rb");
    if (!fp)
        return false;

    char line[4096];
    bool first_line = true;
    while (fgets(line, sizeof(line), fp)) {
        char *p = line;
        if (first_line && (unsigned char)p[0] == 0xEF &&
            (unsigned char)p[1] == 0xBB && (unsigned char)p[2] == 0xBF) {
            p += 3;
        }
        first_line = false;

        size_t len = strlen(p);
        while (len > 0 && (p[len - 1] == '\n' || p[len - 1] == '\r'))
            p[--len] = '\0';
        if (len == 0 || p[0] == '#')
            continue;

        char *tab = strchr(p, '\t');
        if (!tab)
            continue;
        size_t klen = (size_t)(tab - p);
        char *val = tab + 1;
        /* Take first space-separated candidate */
        char *sp = strchr(val, ' ');
        size_t vlen = sp ? (size_t)(sp - val) : strlen(val);
        opencc_dict_put(dict, p, klen, val, vlen);
    }
    fclose(fp);
    return true;
}

static size_t utf8_char_len(unsigned char c)
{
    if (c < 0x80) return 1;
    if ((c & 0xE0) == 0xC0) return 2;
    if ((c & 0xF0) == 0xE0) return 3;
    if ((c & 0xF8) == 0xF0) return 4;
    return 1;
}

char *opencc_dict_convert(const OpenccDict *dict, const char *utf8_in)
{
    if (!utf8_in)
        return xstrdup("");
    if (!dict || dict->count == 0)
        return xstrdup(utf8_in);

    StrBuf out;
    sb_init(&out);
    size_t len = strlen(utf8_in);
    size_t pos = 0;

    while (pos < len) {
        /* Collect UTF-8 character boundaries starting at pos up to max_key_bytes */
        size_t ends[32];
        size_t n_ends = 0;
        size_t cur = pos;
        while (cur < len && n_ends < 32) {
            size_t cl = utf8_char_len((unsigned char)utf8_in[cur]);
            if (cur + cl > len) cl = len - cur;
            cur += cl;
            if (cur - pos > dict->max_key_bytes)
                break;
            ends[n_ends++] = cur;
        }

        const char *matched_val = NULL;
        size_t matched_end = 0;
        for (size_t k = n_ends; k > 0; k--) {
            size_t cand_end = ends[k - 1];
            const char *v = opencc_dict_get(dict, utf8_in + pos, cand_end - pos);
            if (v) {
                matched_val = v;
                matched_end = cand_end;
                break;
            }
        }

        if (matched_val) {
            sb_append_str(&out, matched_val);
            pos = matched_end;
        } else {
            size_t cl = utf8_char_len((unsigned char)utf8_in[pos]);
            if (pos + cl > len) cl = len - pos;
            sb_append(&out, utf8_in + pos, cl);
            pos += cl;
        }
    }

    return out.data ? out.data : xstrdup("");
}

bool ai_sub_convert_doc_opencc(SubDoc *doc, const OpenccDict *dict)
{
    if (!doc || !dict)
        return false;
    for (size_t i = 0; i < doc->count; i++) {
        free(doc->entries[i].trans_text);
        doc->entries[i].trans_text = opencc_dict_convert(dict, doc->entries[i].orig_text);
    }
    return true;
}

/* ============================================================================
 * OpenAI Chat Completions prompt builder & response/SSE parser
 * ========================================================================== */

static const char *normalize_reasoning_effort(const char *effort)
{
    if (!effort || !effort[0])
        return NULL;
    if (ai_strcasecmp(effort, "off") == 0 || ai_strcasecmp(effort, "none") == 0)
        return "none";
    if (ai_strcasecmp(effort, "low") == 0)
        return "low";
    if (ai_strcasecmp(effort, "medium") == 0)
        return "medium";
    if (ai_strcasecmp(effort, "high") == 0)
        return "high";
    return NULL; /* "auto" or unrecognized -> omit field */
}

bool ai_sub_build_request_json(const SubDoc *doc,
                               size_t start_idx,
                               size_t end_idx,
                               const char *video_title,
                               const char *target_lang,
                               const char *model,
                               const char *reasoning_effort,
                               bool stream,
                               size_t context_count,
                               StrBuf *out_json)
{
    if (!doc || start_idx >= doc->count || start_idx >= end_idx)
        return false;
    if (end_idx > doc->count)
        end_idx = doc->count;

    StrBuf sys_prompt;
    sb_init(&sys_prompt);
    sb_append_str(&sys_prompt,
        "你是一位专业影视字幕翻译专家。请将用户提供的全部字幕准确、自然、连贯地翻译为【");
    sb_append_str(&sys_prompt, target_lang && target_lang[0] ? target_lang : "简体中文");
    sb_append_str(&sys_prompt, "】。\n");
    if (video_title && video_title[0]) {
        sb_append_str(&sys_prompt, "当前视频名称/标题：《");
        sb_append_str(&sys_prompt, video_title);
        sb_append_str(&sys_prompt, "》（请结合片名/剧名准确对照专有名词、人名、地名、作品术语与人物称呼）。\n");
    }
    sb_append_str(&sys_prompt,
        "严格要求：\n"
        "1. 结合整部字幕完整上下文保持语义连贯、称呼统一、口语自然。\n"
        "2. 每条字幕以 [编号] 开头，输出必须严格保留相同的 [编号] 一一对应，禁止合并、遗漏或增删编号。\n"
        "3. 如果某条原字幕包含多行，在译文中用 `\\n`（字面反斜杠加n）表示换行，保持每条编号占单独一行。\n"
        "4. 只输出翻译后的 [编号] 字幕行，不要输出任何解释、开场白或 Markdown 代码块标记。");

    StrBuf user_prompt;
    sb_init(&user_prompt);

    /* Optional preceding context when resuming after length truncation */
    if (start_idx > 0 && context_count > 0) {
        size_t ctx_start = start_idx > context_count ? start_idx - context_count : 0;
        sb_append_str(&user_prompt, "以下是前文已翻译的上下文（仅供参考，请勿重复输出这些编号）：\n");
        for (size_t i = ctx_start; i < start_idx; i++) {
            char num[32];
            snprintf(num, sizeof(num), "[%d] ", doc->entries[i].id);
            sb_append_str(&user_prompt, num);
            const char *t = doc->entries[i].trans_text ? doc->entries[i].trans_text : doc->entries[i].orig_text;
            for (const char *q = t; *q; q++) {
                if (*q == '\n') sb_append_str(&user_prompt, "\\n");
                else if (*q != '\r') sb_append_char(&user_prompt, *q);
            }
            sb_append_char(&user_prompt, '\n');
        }
        sb_append_str(&user_prompt, "\n请从下面开始继续翻译：\n");
    }

    for (size_t i = start_idx; i < end_idx; i++) {
        char num[32];
        snprintf(num, sizeof(num), "[%d] ", doc->entries[i].id);
        sb_append_str(&user_prompt, num);
        for (const char *q = doc->entries[i].orig_text; *q; q++) {
            if (*q == '\n') sb_append_str(&user_prompt, "\\n");
            else if (*q != '\r') sb_append_char(&user_prompt, *q);
        }
        sb_append_char(&user_prompt, '\n');
    }

    const char *norm_effort = normalize_reasoning_effort(reasoning_effort);
    bool thinking_active = norm_effort && strcmp(norm_effort, "none") != 0;

    sb_init(out_json);
    sb_append_str(out_json, "{\"model\":");
    sb_append_json_escaped(out_json, model && model[0] ? model : "gpt-4o-mini");
    sb_append_str(out_json, ",\"stream\":");
    sb_append_str(out_json, stream ? "true" : "false");
    if (norm_effort) {
        sb_append_str(out_json, ",\"reasoning_effort\":");
        sb_append_json_escaped(out_json, norm_effort);
    }
    if (!thinking_active) {
        sb_append_str(out_json, ",\"temperature\":0.3");
    }
    sb_append_str(out_json, ",\"messages\":[{\"role\":\"system\",\"content\":");
    sb_append_json_escaped(out_json, sys_prompt.data);
    sb_append_str(out_json, "},{\"role\":\"user\",\"content\":");
    sb_append_json_escaped(out_json, user_prompt.data);
    sb_append_str(out_json, "}]}");

    sb_free(&sys_prompt);
    sb_free(&user_prompt);
    return true;
}

static char *unescape_literal_newlines(const char *s, size_t len)
{
    StrBuf sb;
    sb_init(&sb);
    for (size_t i = 0; i < len; i++) {
        if (s[i] == '\\' && i + 1 < len && (s[i + 1] == 'n' || s[i + 1] == 'N')) {
            sb_append_char(&sb, '\n');
            i++;
        } else {
            sb_append_char(&sb, s[i]);
        }
    }
    return sb.data ? sb.data : xstrdup("");
}

size_t ai_sub_apply_numbered_translations(SubDoc *doc, const char *ai_text)
{
    if (!doc || !ai_text)
        return 0;

    size_t applied = 0;
    int cur_id = 0;
    StrBuf cur_val;
    sb_init(&cur_val);

    const char *p = ai_text;
    while (*p) {
        const char *eol = strchr(p, '\n');
        size_t len = eol ? (size_t)(eol - p) : strlen(p);
        while (len > 0 && p[len - 1] == '\r')
            len--;

        /* Skip leading spaces */
        const char *s = p;
        size_t slen = len;
        while (slen > 0 && (*s == ' ' || *s == '\t')) {
            s++;
            slen--;
        }

        /* Ignore markdown code fences */
        if (slen >= 3 && strncmp(s, "```", 3) == 0) {
            p = eol ? eol + 1 : p + len;
            continue;
        }

        /* Check for [digits] prefix */
        int parsed_id = 0;
        const char *after_bracket = NULL;
        if (slen >= 3 && s[0] == '[') {
            const char *q = s + 1;
            if (q < s + slen && isdigit((unsigned char)*q)) {
                while (q < s + slen && isdigit((unsigned char)*q)) {
                    parsed_id = parsed_id * 10 + (*q - '0');
                    q++;
                }
                if (q < s + slen && *q == ']') {
                    q++;
                    while (q < s + slen && (*q == ' ' || *q == '\t' || *q == ':'))
                        q++;
                    after_bracket = q;
                }
            }
        }

        if (after_bracket && parsed_id >= 1 && (size_t)parsed_id <= doc->count) {
            if (cur_id >= 1 && (size_t)cur_id <= doc->count && cur_val.len > 0) {
                free(doc->entries[cur_id - 1].trans_text);
                doc->entries[cur_id - 1].trans_text = unescape_literal_newlines(cur_val.data, cur_val.len);
                applied++;
            }
            cur_id = parsed_id;
            cur_val.len = 0;
            if (cur_val.data) cur_val.data[0] = '\0';
            sb_append(&cur_val, after_bracket, (size_t)((s + slen) - after_bracket));
        } else if (cur_id >= 1 && slen > 0) {
            /* Continuation line for previous numbered entry */
            if (cur_val.len > 0)
                sb_append_char(&cur_val, '\n');
            sb_append(&cur_val, s, slen);
        }

        p = eol ? eol + 1 : p + len;
    }

    if (cur_id >= 1 && (size_t)cur_id <= doc->count && cur_val.len > 0) {
        free(doc->entries[cur_id - 1].trans_text);
        doc->entries[cur_id - 1].trans_text = unescape_literal_newlines(cur_val.data, cur_val.len);
        applied++;
    }

    sb_free(&cur_val);
    return applied;
}

bool ai_sub_parse_sse_chunk(const char *json_line, StrBuf *delta_out,
                            char *finish_reason, size_t fr_size)
{
    if (!json_line)
        return false;
    const char *p = json_line;
    while (*p == ' ' || *p == '\t') p++;
    if (strncmp(p, "data:", 5) == 0) {
        p += 5;
        while (*p == ' ' || *p == '\t') p++;
    }
    if (strncmp(p, "[DONE]", 6) == 0)
        return false;

    if (finish_reason && fr_size > 0) {
        char fr[64] = {0};
        if (json_get_string_field(p, "finish_reason", fr, sizeof(fr)) && fr[0]) {
            snprintf(finish_reason, fr_size, "%s", fr);
        }
    }

    const char *delta = json_find_key(p, "delta");
    if (!delta)
        return false;
    const char *content = json_find_key(delta, "content");
    if (!content || *content != '"')
        return false;

    const char *cp = content;
    return json_parse_string(&cp, delta_out);
}

bool ai_sub_parse_chat_response(const char *json_body, StrBuf *content_out,
                                char *finish_reason, size_t fr_size)
{
    if (!json_body)
        return false;
    if (finish_reason && fr_size > 0) {
        char fr[64] = {0};
        if (json_get_string_field(json_body, "finish_reason", fr, sizeof(fr)) && fr[0]) {
            snprintf(finish_reason, fr_size, "%s", fr);
        }
    }
    const char *msg = json_find_key(json_body, "message");
    const char *content = msg ? json_find_key(msg, "content") : json_find_key(json_body, "content");
    if (!content || *content != '"')
        return false;
    const char *cp = content;
    return json_parse_string(&cp, content_out);
}

size_t ai_sub_first_missing_index(const SubDoc *doc)
{
    if (!doc) return 0;
    for (size_t i = 0; i < doc->count; i++) {
        if (!doc->entries[i].trans_text || !doc->entries[i].trans_text[0])
            return i;
    }
    return doc->count;
}

size_t ai_sub_find_index_at_time(const SubDoc *doc, int64_t pos_ms)
{
    if (!doc || doc->count == 0)
        return 0;
    if (pos_ms < 0)
        pos_ms = 0;
    for (size_t i = 0; i < doc->count; i++) {
        if (pos_ms >= doc->entries[i].start_ms && pos_ms <= doc->entries[i].end_ms)
            return i;
        if (doc->entries[i].start_ms >= pos_ms)
            return i;
    }
    return doc->count - 1;
}

static bool ai_contains_icase(const char *haystack, const char *needle)
{
    if (!haystack || !needle || !needle[0])
        return false;
    size_t nlen = strlen(needle);
    for (const char *p = haystack; *p; p++) {
        size_t i = 0;
        while (i < nlen && p[i] &&
               tolower((unsigned char)p[i]) == tolower((unsigned char)needle[i])) {
            i++;
        }
        if (i == nlen)
            return true;
    }
    return false;
}

bool ai_sub_build_test_request_json(const char *model, const char *reasoning_effort, StrBuf *out_json)
{
    if (!out_json)
        return false;
    const char *norm_effort = normalize_reasoning_effort(reasoning_effort);
    sb_append_str(out_json, "{\"model\":");
    sb_append_json_escaped(out_json, (model && model[0]) ? model : "gpt-4o-mini");
    sb_append_str(out_json, ",\"stream\":false");
    if (norm_effort) {
        sb_append_str(out_json, ",\"reasoning_effort\":");
        sb_append_json_escaped(out_json, norm_effort);
    }
    sb_append_str(out_json,
                  ",\"messages\":[{\"role\":\"user\",\"content\":\"please answer success\"}]}");
    return out_json->data != NULL;
}

bool ai_sub_check_test_reply(const char *reply)
{
    if (!reply || !reply[0])
        return false;
    if (ai_contains_icase(reply, "failed"))
        return false;
    return ai_contains_icase(reply, "success");
}

