// The union of client.h, archive.h and media_driver.h: ergo-aeron-sys compiles this one file, so
// every Aeron function and type is declared once whichever Components are enabled.
#include "client.h"
#include "archive.h"
#include "media_driver.h"

// Completes aeron_context_t. ergo-aeron clears its CnC mapping after a failed aeron_init. It is not
// in client.h, because the generator would then add accessors for every field.
#include <aeron_context.h>
