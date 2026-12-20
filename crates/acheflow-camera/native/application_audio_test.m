// Run with clang -fobjc-arc -fblocks -framework AppKit -framework AVFoundation
// -framework CoreAudio -framework AudioToolbox application_audio_test.m -o <test>.
#import "application_audio.m"
#include <assert.h>
#include <mach/mach_time.h>

static AudioTimeStamp timestamp(double seconds) {
    mach_timebase_info_data_t info;
    mach_timebase_info(&info);
    AudioTimeStamp time = {0};
    time.mFlags = kAudioTimeStampHostTimeValid;
    time.mHostTime = (uint64_t)(seconds * 1e9 * info.denom / info.numer);
    return time;
}

static AcheflowApplicationAudio *fixture(double sampleRate) {
    AcheflowApplicationAudio *capture = [AcheflowApplicationAudio new];
    capture.ring = calloc(1, sizeof(AudioRing));
    capture.format = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32 sampleRate:sampleRate channels:2 interleaved:YES];
    AVAudioFormat *output = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatInt16 sampleRate:48000 channels:2 interleaved:YES];
    capture.converter = [[AVAudioConverter alloc] initFromFormat:capture.format toFormat:output];
    capture.converter.primeMethod = AVAudioConverterPrimeMethod_None;
    capture.output = [[AVAudioPCMBuffer alloc] initWithPCMFormat:output frameCapacity:32768];
    return capture;
}

static void inventory(void *context, const char *identity, const char *name) {
    assert(identity && name);
    assert(strcmp(identity, NSBundle.mainBundle.bundleIdentifier.UTF8String) != 0);
    (*(unsigned *)context)++;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc > 1 && strcmp(argv[1], "--packaged-support") == 0) {
            int support = acheflow_application_audio_support();
            assert(support == 0 || support == 7);
            if (support == 7) {
                puts("packaged capture correctly unavailable on this OS (no taps opened)");
                return 0;
            }
            unsigned count = 0;
            acheflow_audio_applications(&count, inventory);
            printf("packaged capture availability and application inventory passed (%u candidates, no taps opened)\n", count);
            return 0;
        }
        AcheflowApplicationAudio *capture = fixture(48000);
        float stereo[960*2];
        for (int i = 0; i < 960; i++) { stereo[i*2] = .25; stereo[i*2+1] = -.5; }
        AudioBufferList input = {.mNumberBuffers = 1, .mBuffers = {{.mNumberChannels=2, .mDataByteSize=sizeof(stereo), .mData=stereo}}};
        AudioTimeStamp time = timestamp(10);
        int16_t pcm[65536]; int64_t pts = 0;
        assert(acheflow_application_audio_read((__bridge void *)capture, pcm, &pts) == 0);
        audioIO(0, &time, &input, &time, NULL, NULL, capture.ring);
        int frames = acheflow_application_audio_read((__bridge void *)capture, pcm, &pts);
        assert(frames == 960 && llabs(pts - 480000) <= 1);
        for (int i = 0; i < frames; i++) { assert(abs(pcm[i*2] - 8192) <= 1); assert(abs(pcm[i*2+1] + 16384) <= 1); }
        // Bounded queue drops whole newest buffers and resumes with the source timestamp.
        for (int i = 0; i < 100; i++) {
            time = timestamp(10.02 + i * .02);
            audioIO(0, &time, &input, &time, NULL, NULL, capture.ring);
        }
        int count = 0;
        while (acheflow_application_audio_read((__bridge void *)capture, pcm, &pts) > 0) count++;
        assert(count == SLOT_COUNT - 1);
        time = timestamp(15);
        audioIO(0, &time, &input, &time, NULL, NULL, capture.ring);
        assert(acheflow_application_audio_read((__bridge void *)capture, pcm, &pts) == 960);
        assert(llabs(pts - 720000) <= 1);
        // Planar stereo remains stereo; malformed and oversized callbacks are discarded.
        float left[128], right[128];
        for (int i = 0; i < 128; i++) { left[i] = -.25; right[i] = .5; }
        struct { UInt32 count; AudioBuffer buffers[2]; } planar = {2, {{1,sizeof(left),left},{1,sizeof(right),right}}};
        time = timestamp(16);
        audioIO(0, &time, (const AudioBufferList *)&planar, &time, NULL, NULL, capture.ring);
        frames = acheflow_application_audio_read((__bridge void *)capture, pcm, &pts);
        assert(frames == 128 && pcm[0] < 0 && pcm[1] > 0);
        planar.buffers[1].mData = NULL;
        audioIO(0, &time, (const AudioBufferList *)&planar, &time, NULL, NULL, capture.ring);
        assert(acheflow_application_audio_read((__bridge void *)capture, pcm, &pts) == 0);
        input.mBuffers[0].mDataByteSize = (MAX_FRAMES+1)*2*sizeof(float);
        audioIO(0, &time, &input, &time, NULL, NULL, capture.ring);
        assert(acheflow_application_audio_read((__bridge void *)capture, pcm, &pts) == 0);
        closeCapture(capture);
        // Conversion at 44.1kHz preserves channel separation and bounds one second of PCM.
        capture = fixture(44100);
        input.mBuffers[0].mDataByteSize = 441*2*sizeof(float);
        int total = 0;
        for (int i = 0; i < 100; i++) {
            time = timestamp(20+i*.01);
            audioIO(0, &time, &input, &time, NULL, NULL, capture.ring);
            frames = acheflow_application_audio_read((__bridge void *)capture, pcm, &pts);
            assert(frames >= 0 && frames <= 32768);
            if (frames) { assert(pcm[frames*2-2] > 0 && pcm[frames*2-1] < 0); }
            total += frames;
        }
        assert(total > 47000 && total <= 48000);
        closeCapture(capture);
        puts("application audio: ring bounds, stereo, timestamps, overflow recovery and 44.1kHz conversion passed");
    }
}
