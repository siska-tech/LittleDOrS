#ifndef LD_DEVICE_H
#define LD_DEVICE_H
#include "littledors.h"

#define LD_DEVICE_DISPATCH UINT32_C(0x00100000)
enum {
    LD_DEVICE_ENUMERATE, LD_DEVICE_DESCRIBE, LD_DEVICE_ACQUIRE, LD_DEVICE_SUBMIT,
    LD_DEVICE_POLL, LD_DEVICE_CANCEL, LD_DEVICE_RELEASE
};
enum { LD_DEVICE_REQUEST_BYTES = 16, LD_DEVICE_RESPONSE_BYTES = 24 };
enum { LD_SENSOR = 5, LD_SAMPLE = 1, LD_DEVICE_READY = 1, LD_DEVICE_STOPPING = 3, LD_DEVICE_QUARANTINED = 5 };

static inline uint32_t ld_device_word(const uint8_t *response, unsigned index)
{
    const uint8_t *word = response + 4 * index;
    return (uint32_t)word[0] | (uint32_t)word[1] << 8 |
           (uint32_t)word[2] << 16 | (uint32_t)word[3] << 24;
}

static inline void ld_device_request(uint8_t *request, uint8_t op, uint32_t id,
                                     uint32_t generation, uint32_t argument)
{
    request[0] = 1;
    request[1] = 0;
    request[2] = op;
    request[3] = 0;
    const uint32_t fields[] = { id, generation, argument };
    for (unsigned i = 0; i < 3; ++i) {
        for (unsigned byte = 0; byte < 4; ++byte) {
            request[4 + 4 * i + byte] = (uint8_t)(fields[i] >> (8 * byte));
        }
    }
}
#endif
