#ifndef MP_SUB_EXPORT_H
#define MP_SUB_EXPORT_H

#include <stdbool.h>

struct MPContext;

// Export an embedded text subtitle track (identified by ff_index in filename)
// to a UTF-8 ASS file at out_path. Safe to call without holding mp_core_lock.
bool mp_export_embedded_subtitle(struct MPContext *mpctx, const char *filename,
                                 int ff_index, const char *out_path);

#endif
