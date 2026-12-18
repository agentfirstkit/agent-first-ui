// Test-only public Foundation initialization before the bundled network process
// enters its sandbox. The affected startup stack is shared-cookie initialization
// -> CFNetwork loader -> SecKeychainAddCallback -> CoreAnalytics bootstrap lookup.
// An ephemeral NSURLSession data: task initializes that loader without contacting
// a server or opening a persistent user cookie store. No methods, sandbox rules
// or cookie policies are replaced. Markers prove load and completion per process;
// the fixed test entrypoint owns the temporary library and marker file.
#import <Foundation/Foundation.h>
#import <mach-o/dyld.h>
#include <dlfcn.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

__attribute__((constructor)) static void prewarm_network_loader(void) {
    char executable[4096];
    uint32_t size = sizeof(executable);
    if (_NSGetExecutablePath(executable, &size) != 0 ||
        strstr(executable, "com.apple.WebKit.Networking") == NULL) return;
    Dl_info image;
    char marker[4096] = {0};
    FILE *events = NULL;
    if (dladdr((const void *)&prewarm_network_loader, &image) != 0 && image.dli_fname != NULL) {
        (void)snprintf(marker, sizeof(marker), "%s.events", image.dli_fname);
        events = fopen(marker, "a");
        if (events != NULL) {
            fprintf(events, "network loaded pid=%d\n", getpid());
            fflush(events);
        }
    }
    @autoreleasepool {
        NSURLSessionConfiguration *configuration =
            [NSURLSessionConfiguration ephemeralSessionConfiguration];
        NSURLSession *session = [NSURLSession sessionWithConfiguration:configuration];
        dispatch_semaphore_t initialized = dispatch_semaphore_create(0);
        NSURLSessionDataTask *task = [session
            dataTaskWithURL:[NSURL URLWithString:@"data:text/plain,prewarm"]
            completionHandler:^(__unused NSData *data, __unused NSURLResponse *response,
                                __unused NSError *error) {
                dispatch_semaphore_signal(initialized);
            }];
        [task resume];
        long status = dispatch_semaphore_wait(initialized,
            dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
        [session invalidateAndCancel];
        if (events != NULL) {
            fprintf(events, "network completed pid=%d status=%ld\n", getpid(), status);
            fclose(events);
        }
    }
}
