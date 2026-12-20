// Core Audio process taps. The realtime callback only copies into a fixed SPSC ring.
#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreAudio/CoreAudio.h>
#import <CoreAudio/CATapDescription.h>
#import <CoreAudio/AudioHardwareTapping.h>
#include <stdatomic.h>
#include <libproc.h>
#include <unistd.h>

#define SLOT_COUNT 16
#define MAX_FRAMES 4096
_Static_assert(ATOMIC_INT_LOCK_FREE == 2, "Audio ring indices must be lock free");

typedef struct {
    uint32_t frames;
    uint64_t host_time;
    float samples[MAX_FRAMES * 2];
} AudioSlot;

typedef struct {
    _Atomic uint32_t write_index, read_index;
    AudioSlot slots[SLOT_COUNT];
} AudioRing;

@interface AcheflowApplicationAudio : NSObject
@property AudioObjectID tap;
@property AudioObjectID device;
@property AudioDeviceIOProcID io;
@property AudioRing *ring;
@property NSString *bundleID;
@property NSArray<NSNumber *> *processes;
@property AVAudioConverter *converter;
@property AVAudioFormat *format;
@property AVAudioPCMBuffer *output;
@property int64_t nextPTS;
@property int64_t nextInputPTS;
@property BOOL hasPTS;
@end
@implementation AcheflowApplicationAudio
@end

static BOOL property(AudioObjectID object, AudioObjectPropertySelector selector, void *value, UInt32 size) {
    AudioObjectPropertyAddress address = {selector, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain};
    return AudioObjectGetPropertyData(object, &address, 0, NULL, &size, value) == noErr;
}

static BOOL ownApplication(NSRunningApplication *app) {
    NSString *ownID = NSBundle.mainBundle.bundleIdentifier;
    NSString *ownPath = NSBundle.mainBundle.bundleURL.path;
    return app.processIdentifier == getpid() ||
        (ownID && [app.bundleIdentifier isEqualToString:ownID]) ||
        [app.bundleURL.path isEqualToString:ownPath] ||
        [app.bundleIdentifier hasPrefix:@"com.acheflow."];
}

int acheflow_application_audio_support(void) {
    if (@available(macOS 14.2, *)) {
        return [NSBundle.mainBundle objectForInfoDictionaryKey:@"NSAudioCaptureUsageDescription"] ? 0 : 3;
    }
    return 7;
}

void acheflow_audio_applications(void *context, void (*callback)(void *, const char *, const char *)) {
    @autoreleasepool {
        if (@available(macOS 14.2, *)) {
            NSMutableDictionary<NSString *, NSRunningApplication *> *apps = [NSMutableDictionary dictionary];
            NSMutableSet<NSString *> *ambiguous = [NSMutableSet set];
            for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
                if (!app.bundleIdentifier.length || !app.bundleURL || app.terminated || ownApplication(app)) continue;
                if (apps[app.bundleIdentifier]) [ambiguous addObject:app.bundleIdentifier];
                apps[app.bundleIdentifier] = app;
            }
            for (NSString *identity in apps) {
                if ([ambiguous containsObject:identity]) continue;
                NSRunningApplication *app = apps[identity];
                callback(context, identity.UTF8String, (app.localizedName ?: identity).UTF8String);
            }
        }
    }
}

// Resolve the selected bundle afresh. Helpers must live inside that exact app bundle;
// string prefixes of bundle IDs and arbitrary PID reuse are never trusted.
static NSArray<NSNumber *> *applicationProcesses(NSString *bundleID, int *status) API_AVAILABLE(macos(14.2)) {
    NSMutableArray<NSRunningApplication *> *matches = [NSMutableArray array];
    for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
        if ([app.bundleIdentifier isEqualToString:bundleID] && !app.terminated && !ownApplication(app)) [matches addObject:app];
    }
    if (matches.count != 1) { *status = matches.count ? 8 : 1; return nil; }
    NSRunningApplication *app = matches.firstObject;
    NSString *prefix = [app.bundleURL.path stringByAppendingString:@"/"];
    if (!app.bundleURL || !prefix.length) { *status = 1; return nil; }
    AudioObjectPropertyAddress address = {kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain};
    UInt32 size = 0;
    if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &address, 0, NULL, &size) != noErr || size > 1024 * 1024) { *status = 5; return nil; }
    NSMutableData *data = [NSMutableData dataWithLength:size];
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, 0, NULL, &size, data.mutableBytes) != noErr) { *status = 5; return nil; }
    NSMutableArray<NSNumber *> *processes = [NSMutableArray array];
    const AudioObjectID *objects = data.bytes;
    for (NSUInteger i = 0; i < size / sizeof(AudioObjectID); i++) {
        pid_t pid = 0;
        if (!property(objects[i], kAudioProcessPropertyPID, &pid, sizeof(pid)) || pid <= 0 || pid == getpid()) continue;
        char path[PROC_PIDPATHINFO_MAXSIZE] = {0};
        if (pid != app.processIdentifier && (proc_pidpath(pid, path, sizeof(path)) <= 0 || ![[NSString stringWithUTF8String:path] hasPrefix:prefix])) continue;
        [processes addObject:@(objects[i])];
    }
    if (!processes.count) { *status = 1; return nil; }
    return [processes sortedArrayUsingSelector:@selector(compare:)];
}

static OSStatus audioIO(AudioObjectID device, const AudioTimeStamp *now, const AudioBufferList *input,
                        const AudioTimeStamp *inputTime, AudioBufferList *output,
                        const AudioTimeStamp *outputTime, void *context) {
    AudioRing *ring = context;
    uint32_t write = atomic_load_explicit(&ring->write_index, memory_order_relaxed);
    uint32_t next = (write + 1) % SLOT_COUNT;
    if (next == atomic_load_explicit(&ring->read_index, memory_order_acquire)) return noErr;
    if (!input || input->mNumberBuffers == 0) return noErr;
    const AudioBuffer *left = &input->mBuffers[0];
    if (!left->mData || left->mNumberChannels == 0 || left->mNumberChannels > 2) return noErr;
    uint32_t frames = left->mDataByteSize / (sizeof(float) * left->mNumberChannels);
    if (frames == 0 || frames > MAX_FRAMES) return noErr;
    AudioSlot *slot = &ring->slots[write];
    const float *l = left->mData;
    if (left->mNumberChannels == 2) {
        memcpy(slot->samples, l, frames * sizeof(float) * 2);
    } else {
        const float *r = l;
        if (input->mNumberBuffers > 1) {
            const AudioBuffer *right = &input->mBuffers[1];
            if (!right->mData || right->mNumberChannels != 1 || right->mDataByteSize < frames * sizeof(float)) return noErr;
            r = right->mData;
        }
        for (uint32_t i = 0; i < frames; i++) { slot->samples[i*2] = l[i]; slot->samples[i*2+1] = r[i]; }
    }
    slot->frames = frames;
    slot->host_time = (inputTime->mFlags & kAudioTimeStampHostTimeValid) ? inputTime->mHostTime : now->mHostTime;
    atomic_store_explicit(&ring->write_index, next, memory_order_release);
    return noErr;
}

static void closeCapture(AcheflowApplicationAudio *capture) {
    if (@available(macOS 14.2, *)) {
        if (capture.io) {
            AudioDeviceStop(capture.device, capture.io);
            AudioDeviceDestroyIOProcID(capture.device, capture.io);
        }
        if (capture.device) AudioHardwareDestroyAggregateDevice(capture.device);
        if (capture.tap) AudioHardwareDestroyProcessTap(capture.tap);
    }
    free(capture.ring);
    capture.ring = NULL;
}

void *acheflow_application_audio_open(const char *identity, int *status) {
    @autoreleasepool {
        *status = acheflow_application_audio_support();
        if (*status) return NULL;
        if (@available(macOS 14.2, *)) {
            AcheflowApplicationAudio *capture = [AcheflowApplicationAudio new];
            capture.bundleID = [NSString stringWithUTF8String:identity];
            capture.processes = applicationProcesses(capture.bundleID, status);
            if (!capture.processes.count) return NULL;
            CATapDescription *description = [[CATapDescription alloc] initStereoMixdownOfProcesses:capture.processes];
            description.name = @"Acheflow application audio";
            description.privateTap = YES;
            description.exclusive = NO;
            description.muteBehavior = CATapUnmuted;
            AudioObjectID tap = 0;
            OSStatus error = AudioHardwareCreateProcessTap(description, &tap);
            capture.tap = tap;
            if (error != noErr) { *status = error == kAudioDevicePermissionsError ? 4 : 5; return NULL; }
            AudioStreamBasicDescription format = {0};
            if (!property(capture.tap, kAudioTapPropertyFormat, &format, sizeof(format)) || format.mFormatID != kAudioFormatLinearPCM || !(format.mFormatFlags & kAudioFormatFlagIsFloat) || format.mBitsPerChannel != 32 || (format.mFormatFlags & kAudioFormatFlagIsBigEndian) || format.mChannelsPerFrame == 0 || format.mChannelsPerFrame > 2 || format.mSampleRate < 8000 || format.mSampleRate > 192000) {
                *status = 6; closeCapture(capture); return NULL;
            }
            NSDictionary *device = @{
                @kAudioAggregateDeviceNameKey: @"Acheflow application audio",
                @kAudioAggregateDeviceUIDKey: NSUUID.UUID.UUIDString,
                @kAudioAggregateDeviceIsPrivateKey: @YES,
                @kAudioAggregateDeviceTapAutoStartKey: @YES,
                @kAudioAggregateDeviceTapListKey: @[@{@kAudioSubTapUIDKey: description.UUID.UUIDString, @kAudioSubTapDriftCompensationKey: @YES}],
            };
            AudioObjectID aggregate = 0;
            error = AudioHardwareCreateAggregateDevice((__bridge CFDictionaryRef)device, &aggregate);
            capture.device = aggregate;
            if (error != noErr) { *status = 5; closeCapture(capture); return NULL; }
            capture.format = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32 sampleRate:format.mSampleRate channels:2 interleaved:YES];
            AVAudioFormat *destination = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatInt16 sampleRate:48000 channels:2 interleaved:YES];
            capture.converter = [[AVAudioConverter alloc] initFromFormat:capture.format toFormat:destination];
            capture.converter.primeMethod = AVAudioConverterPrimeMethod_None;
            capture.output = [[AVAudioPCMBuffer alloc] initWithPCMFormat:destination frameCapacity:32768];
            capture.ring = calloc(1, sizeof(AudioRing));
            if (capture.ring) {
                atomic_init(&capture.ring->write_index, 0);
                atomic_init(&capture.ring->read_index, 0);
            }
            if (!capture.ring || !capture.converter || !capture.output) { *status = 5; closeCapture(capture); return NULL; }
            AudioDeviceIOProcID io = NULL;
            error = AudioDeviceCreateIOProcID(capture.device, audioIO, capture.ring, &io);
            capture.io = io;
            if (error == noErr) error = AudioDeviceStart(capture.device, capture.io);
            if (error != noErr) { *status = error == kAudioDevicePermissionsError ? 4 : 5; closeCapture(capture); return NULL; }
            return (__bridge_retained void *)capture;
        }
        *status = 7; return NULL;
    }
}

// Only the owning worker calls read/changed/close. Converter work never runs in IO.
int acheflow_application_audio_read(void *handle, int16_t *samples, int64_t *pts) {
    @autoreleasepool {
        AcheflowApplicationAudio *capture = (__bridge AcheflowApplicationAudio *)handle;
        AudioRing *ring = capture.ring;
        uint32_t read = atomic_load_explicit(&ring->read_index, memory_order_relaxed);
        if (read == atomic_load_explicit(&ring->write_index, memory_order_acquire)) return 0;
        AudioSlot *slot = &ring->slots[read];
        AVAudioPCMBuffer *source = [[AVAudioPCMBuffer alloc] initWithPCMFormat:capture.format frameCapacity:slot->frames];
        if (!source) return -1;
        source.frameLength = slot->frames;
        memcpy(source.floatChannelData[0], slot->samples, slot->frames * 2 * sizeof(float));
        int64_t timestamp = (int64_t)(AudioConvertHostTimeToNanos(slot->host_time) / 1000000000.0 * 48000.0);
        int64_t inputDuration = llround(slot->frames * 48000.0 / capture.format.sampleRate);
        atomic_store_explicit(&ring->read_index, (read + 1) % SLOT_COUNT, memory_order_release);
        if (!capture.hasPTS || llabs(timestamp - capture.nextInputPTS) > 2) {
            [capture.converter reset];
            capture.nextPTS = timestamp;
            capture.hasPTS = YES;
        }
        capture.nextInputPTS = timestamp + inputDuration;
        __block BOOL supplied = NO;
        NSError *error = nil;
        capture.output.frameLength = 0;
        AVAudioConverterOutputStatus result = [capture.converter convertToBuffer:capture.output error:&error withInputFromBlock:^AVAudioBuffer *(AVAudioPacketCount count, AVAudioConverterInputStatus *state) {
            if (supplied) { *state = AVAudioConverterInputStatus_NoDataNow; return nil; }
            supplied = YES; *state = AVAudioConverterInputStatus_HaveData; return source;
        }];
        if (result == AVAudioConverterOutputStatus_Error || error) return -1;
        UInt32 frames = capture.output.frameLength;
        memcpy(samples, capture.output.int16ChannelData[0], frames * 2 * sizeof(int16_t));
        *pts = capture.nextPTS;
        capture.nextPTS += frames;
        return (int)frames;
    }
}

bool acheflow_application_audio_changed(void *handle) {
    @autoreleasepool {
        if (@available(macOS 14.2, *)) {
            AcheflowApplicationAudio *capture = (__bridge AcheflowApplicationAudio *)handle;
            int status = 0;
            AudioStreamBasicDescription format = {0};
            if (!property(capture.tap, kAudioTapPropertyFormat, &format, sizeof(format)) ||
                format.mSampleRate != capture.format.sampleRate ||
                format.mFormatID != kAudioFormatLinearPCM || !(format.mFormatFlags & kAudioFormatFlagIsFloat) ||
                format.mBitsPerChannel != 32 || format.mChannelsPerFrame > 2) return true;
            return ![capture.processes isEqualToArray:applicationProcesses(capture.bundleID, &status)];
        }
        return true;
    }
}

void acheflow_application_audio_close(void *handle) {
    @autoreleasepool { closeCapture((__bridge_transfer AcheflowApplicationAudio *)handle); }
}
