// Read macOS per-process counters without enabling system-wide sampling.
#include <libproc.h>
#include <mach/mach_time.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    struct rusage_info_v6 info = {0};
    mach_timebase_info_data_t clock;
    if (mach_timebase_info(&clock) != KERN_SUCCESS ||
        proc_pid_rusage(atoi(argv[1]), RUSAGE_INFO_V6, (rusage_info_t *)&info)) {
        perror("process usage");
        return 1;
    }
    printf("%llu %llu %llu %.6f %llu %llu\n", info.ri_phys_footprint,
           info.ri_lifetime_max_phys_footprint, info.ri_energy_nj,
           (info.ri_user_time + info.ri_system_time) * (double)clock.numer / clock.denom / 1e6,
           info.ri_interrupt_wkups, info.ri_instructions);
}
