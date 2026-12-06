/* The movy-audio thread: one SPI frame per 128-sample block (~2.9 ms). */
#ifndef MH_AUDIO_H
#define MH_AUDIO_H

#include <stdint.h>
#include "spi.h"

int  audio_start(mh_spi_t *spi);
void audio_stop(void);
uint64_t audio_frame(void);
int  audio_tid(void);
/* Clock/transport bytes that did not fit one frame's room. Each lost tick is
 * a tick of song position, so this should read 0 for the life of a run. */
uint32_t audio_rt_dropped(void);

#endif
