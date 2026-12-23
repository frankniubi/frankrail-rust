#ifndef FRANKRAIL_TSC_H
#define FRANKRAIL_TSC_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct FraiTscHandle FraiTscHandle;

typedef struct FraiWorldStats {
    uint32_t stations;
    uint32_t platforms;
    uint32_t rails;
    uint32_t routes;
    uint32_t depots;
    uint32_t sidings;
    uint32_t lifts;
    uint32_t active_vehicles;
    uint32_t on_route_vehicles;
    uint32_t active_blocked_rails;
    int64_t current_millis;
} FraiWorldStats;

FraiTscHandle* frai_tsc_load(const char* dimension_dir_utf8, bool parallel);
void frai_tsc_free(FraiTscHandle* handle);
int32_t frai_tsc_stats(const FraiTscHandle* handle, FraiWorldStats* out_stats);
int32_t frai_tsc_tick(FraiTscHandle* handle, int64_t millis_elapsed);
int32_t frai_tsc_find_close_platform(
    const FraiTscHandle* handle,
    int64_t x,
    int64_t y,
    int64_t z,
    int64_t radius,
    int64_t* out_platform_id,
    double* out_dist
);
uint32_t frai_tsc_count_rails_in_radius(
    const FraiTscHandle* handle,
    int64_t x,
    int64_t y,
    int64_t z,
    double radius
);
int32_t frai_tsc_rail_eval_position(
    const FraiTscHandle* handle,
    uint32_t rail_idx,
    double distance,
    bool reverse,
    double* out_x,
    double* out_y,
    double* out_z
);
int32_t frai_tsc_find_path_between_platforms(
    FraiTscHandle* handle,
    int64_t start_platform_id,
    int64_t end_platform_id,
    uint32_t* out_segments,
    int64_t* out_time_ms
);

#ifdef __cplusplus
}
#endif

#endif /* FRANKRAIL_TSC_H */
