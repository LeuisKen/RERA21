#ifndef RERA21_BRIDGING_HEADER_H
#define RERA21_BRIDGING_HEADER_H
#include <stdint.h>

void rera21_ios_main(void);
void rera21_ios_deliver_picked_path(const char *path);
void rera21_ios_update_touch_insets(int32_t left, int32_t top, int32_t right, int32_t bottom);

#endif
