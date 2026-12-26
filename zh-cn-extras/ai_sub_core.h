#ifndef AI_SUB_CORE_H
#define AI_SUB_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef enum {
    SUB_FMT_SRT = 0,
    SUB_FMT_ASS = 1,
    SUB_FMT_VTT = 2
} SubFormat;

typedef enum {
    ZH_SCRIPT_UNKNOWN = 0,
    ZH_SCRIPT_SIMPLIFIED = 1,
    ZH_SCRIPT_TRADITIONAL = 2,
    ZH_SCRIPT_OTHER = 3
} ZhScript;

typedef struct {
    int id;                 /* 1-based index for AI numbering */
    int64_t start_ms;       /* Cue start timestamp in milliseconds */
    int64_t end_ms;         /* Cue end timestamp in milliseconds */
    char *prefix;           /* ASS: "Dialogue: 0,0:00:01.00,0:00:04.00,Default,,0,0,0,," | SRT/VTT: timestamp line */
    char *leading_tags;     /* ASS leading override tags e.g. "{\\an8}" */
    char *orig_text;        /* Plain text to translate (UTF-8, newlines as \n) */
    char *trans_text;       /* Translated text (UTF-8, newlines as \n) */
} SubEntry;

typedef struct {
    SubFormat fmt;
    char *header;           /* ASS header up to and including [Events]+Format line, or VTT header */
    SubEntry *entries;
    size_t count;
    size_t cap;
} SubDoc;

typedef struct {
    char target_lang[64];       /* e.g. "简体中文", "繁体中文", "英语", "自定义" */
    char custom_lang[64];
    char output_mode[32];       /* "pure" or "bilingual" */
    char api_base_url[512];     /* e.g. "https://api.openai.com/v1" */
    char api_key[512];
    char model[128];            /* e.g. "gpt-4o-mini" */
    char reasoning_effort[32];  /* "auto" (omit), "none" (off), "low", "medium", "high" */
    bool use_proxy;
    bool save_next_to_video;    /* default false: save in temp cache dir */
    bool preserve_ass_styles;   /* default true */
} AiSubConfig;

/* Dynamic growable string buffer */
typedef struct {
    char *data;
    size_t len;
    size_t cap;
} StrBuf;

void sb_init(StrBuf *sb);
void sb_free(StrBuf *sb);
bool sb_append(StrBuf *sb, const char *s, size_t n);
bool sb_append_str(StrBuf *sb, const char *s);
bool sb_append_char(StrBuf *sb, char c);
bool sb_append_json_escaped(StrBuf *sb, const char *s);

/* Minimal JSON helpers */
bool ai_json_parse_string(const char **pp, StrBuf *out);
const char *ai_json_find_key(const char *json, const char *key);

/* Config load / save (global persistence in portable_config/script-opts/ai_sub.json) */
void ai_sub_config_defaults(AiSubConfig *cfg);
bool ai_sub_config_load(const char *path, AiSubConfig *cfg);
bool ai_sub_config_save(const char *path, const AiSubConfig *cfg);
const char *ai_sub_effective_target_lang(const AiSubConfig *cfg);

/* Subtitle file parsing & reconstruction */
void sub_doc_free(SubDoc *doc);
bool sub_doc_parse_buffer(const char *raw, size_t raw_len, const char *filename_hint, SubDoc *out);
bool sub_doc_write(const SubDoc *doc, const char *out_path, bool bilingual, bool preserve_ass_styles);
size_t ai_sub_find_index_at_time(const SubDoc *doc, int64_t pos_ms);

/* Simplified / Traditional Chinese detection & OpenCC dictionary conversion */
ZhScript ai_sub_detect_zh_script(const SubDoc *doc);

typedef struct OpenccDict OpenccDict;
OpenccDict *opencc_dict_create(void);
void opencc_dict_free(OpenccDict *dict);
bool opencc_dict_load_file(OpenccDict *dict, const char *path);
char *opencc_dict_convert(const OpenccDict *dict, const char *utf8_in);
bool ai_sub_convert_doc_opencc(SubDoc *doc, const OpenccDict *dict);

/* OpenAI Chat Completions request/response helpers */
bool ai_sub_build_request_json(const SubDoc *doc,
                               size_t start_idx,
                               size_t end_idx,
                               const char *video_title,
                               const char *target_lang,
                               const char *model,
                               const char *reasoning_effort,
                               bool stream,
                               size_t context_count,
                               StrBuf *out_json);

/* Build connection test request ("please answer success") and validate AI reply */
bool ai_sub_build_test_request_json(const char *model, const char *reasoning_effort, StrBuf *out_json);
bool ai_sub_check_test_reply(const char *reply);

/* Parse "[1] text..." numbered lines into doc->entries[i].trans_text.
 * Returns number of entries populated. */
size_t ai_sub_apply_numbered_translations(SubDoc *doc, const char *ai_text);

/* Extract delta.content and finish_reason from a single OpenAI SSE JSON chunk */
bool ai_sub_parse_sse_chunk(const char *json_line, StrBuf *delta_out, char *finish_reason, size_t fr_size);

/* Extract message.content and finish_reason from a non-streaming OpenAI JSON response */
bool ai_sub_parse_chat_response(const char *json_body, StrBuf *content_out, char *finish_reason, size_t fr_size);

/* Find first entry index (0-based) without trans_text; returns doc->count if all translated */
size_t ai_sub_first_missing_index(const SubDoc *doc);

#endif
