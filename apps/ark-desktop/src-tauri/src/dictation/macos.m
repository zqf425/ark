// Runs on the desktop blocking worker. Framework completion handlers can run
// long after cancellation, so they only retain ARC-owned response state.
#import <AVFoundation/AVFoundation.h>
#import <Foundation/Foundation.h>
#import <Speech/Speech.h>
#import <dispatch/dispatch.h>

#include <stdint.h>
#include <stdatomic.h>

// The negative values are the private ABI shared with macos.rs.
enum {
    ArkPermissionDenied = -1,
    ArkMicrophone = -2,
    ArkOfflineUnavailable = -3,
    ArkRecognizerMissing = -4,
    ArkNoSpeech = -5,
    ArkTimeout = -6,
    ArkCancelled = -7,
    ArkFailed = -8,
    ArkPending = 0,
    ArkFinal = 1,
};

typedef struct {
    const void *context;
    uint8_t (*poll)(const void *);
    uint8_t (*update)(const void *, float, const uint8_t *, size_t);
    void (*finishing)(const void *);
} ArkControl;

static double now(void) {
    return NSProcessInfo.processInfo.systemUptime;
}

// A stop before capture has no buffered audio to finalize.
static int beforeCapture(ArkControl control) {
    switch (control.poll(control.context)) {
        case 1: return ArkNoSpeech;
        case 2: return ArkCancelled;
        default: return ArkPending;
    }
}

static int awaitPermission(dispatch_semaphore_t done, ArkControl control, double deadline) {
    for (;;) {
        int signal = beforeCapture(control);
        if (signal) return signal;
        if (now() >= deadline) return ArkTimeout;
        if (!dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 40 * NSEC_PER_MSEC))) {
            return beforeCapture(control);
        }
    }
}

static int authorizeSpeech(ArkControl control, double deadline) {
    // TCC terminates an unbundled process missing a purpose string.
    NSBundle *bundle = NSBundle.mainBundle;
    if (![bundle objectForInfoDictionaryKey:@"NSSpeechRecognitionUsageDescription"] ||
        ![bundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"]) {
        return ArkPermissionDenied;
    }
    if (SFSpeechRecognizer.authorizationStatus == SFSpeechRecognizerAuthorizationStatusNotDetermined) {
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        [SFSpeechRecognizer requestAuthorization:^(SFSpeechRecognizerAuthorizationStatus status) {
            (void)status;
            dispatch_semaphore_signal(done);
        }];
        int result = awaitPermission(done, control, deadline);
        if (result) return result;
    }
    return SFSpeechRecognizer.authorizationStatus == SFSpeechRecognizerAuthorizationStatusAuthorized
        ? beforeCapture(control) : ArkPermissionDenied;
}

static int authorizeMicrophone(ArkControl control, double deadline) {
    int signal = beforeCapture(control);
    if (signal) return signal;
    if (now() >= deadline) return ArkTimeout;
    if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio] ==
        AVAuthorizationStatusNotDetermined) {
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {
            (void)granted;
            dispatch_semaphore_signal(done);
        }];
        int result = awaitPermission(done, control, deadline);
        if (result) return result;
    }
    return [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio] ==
        AVAuthorizationStatusAuthorized ? beforeCapture(control) : ArkPermissionDenied;
}

// Service-backed input uses only the microphone, even when access to
// Apple's speech recognizer is unavailable or explicitly denied.
int ark_authorize_microphone(const void *context, uint8_t (*poll)(const void *)) {
    @autoreleasepool {
        @try {
            if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"]) {
                return ArkPermissionDenied;
            }
            ArkControl control = {.context = context, .poll = poll};
            return authorizeMicrophone(control, now() + 30);
        } @catch (NSException *exception) {
            (void)exception;
            return ArkMicrophone;
        }
    }
}

static int recognitionError(NSError *error) {
    if ([error.domain isEqualToString:@"kLSRErrorDomain"]) {
        if (error.code == 102 || error.code == 201) return ArkOfflineUnavailable;
    }
    if ([error.domain isEqualToString:@"kAFAssistantErrorDomain"]) {
        if (error.code == 1110) return ArkNoSpeech;
        if (error.code == 1700) return ArkPermissionDenied;
    }
    return ArkFailed;
}

@interface ArkSpeechResponse : NSObject {
@public
    _Atomic(float) power;
}
@property(atomic, copy) NSString *preview;
@property(atomic) BOOL heard;
@property(atomic, copy) NSString *text;
@property(atomic) int status;
@end

@implementation ArkSpeechResponse
@end

static SFSpeechRecognitionTask *listen(SFSpeechRecognizer *recognizer,
                                       SFSpeechAudioBufferRecognitionRequest *request,
                                       ArkSpeechResponse *state) {
    return [recognizer recognitionTaskWithRequest:request
        resultHandler:^(SFSpeechRecognitionResult *result, NSError *error) {
            if (state.status != ArkPending) return;
            if (error) {
                state.status = recognitionError(error);
                return;
            }
            NSString *text = [result.bestTranscription.formattedString
                stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
            if (text.length) {
                state.heard = YES;
                if (!result.isFinal) state.preview = text;
            }
            if (result.isFinal) {
                state.text = text;
                state.status = text.length ? ArkFinal : ArkNoSpeech;
            }
        }];
}

// Approximate mean square from every fourth frame in AVAudioEngine's Float32
// stream. The tap publishes one scalar; conversion to dB and IPC run elsewhere.
static float meanSquare(AVAudioPCMBuffer *buffer) {
    float *const *data = buffer.floatChannelData;
    NSUInteger frames = buffer.frameLength;
    NSUInteger stride = buffer.stride;
    NSUInteger channels = MIN(buffer.format.channelCount, 2u);
    if (!data || !frames || !stride || !channels) return 0;
    float sum = 0;
    for (NSUInteger channel = 0; channel < channels; channel++) {
        const float *samples = data[channel];
        for (NSUInteger i = 0; i < frames; i += 4) {
            float sample = samples[i * stride];
            sum += sample * sample;
        }
    }
    return sum / (channels * ((frames + 3) / 4));
}

// The microphone is detached before the bounded wait for a final transcript.
static int record(SFSpeechAudioBufferRecognitionRequest *request, ArkSpeechResponse *state,
                  ArkControl control) {
    AVAudioEngine *engine = [[AVAudioEngine alloc] init];
    AVAudioInputNode *input = engine.inputNode;
    AVAudioFormat *format = [input outputFormatForBus:0];
    if (format.channelCount == 0 || format.sampleRate <= 0) return ArkMicrophone;
    BOOL installed = NO;
    @try {
        [input installTapOnBus:0 bufferSize:1024 format:nil
            block:^(AVAudioPCMBuffer *buffer, AVAudioTime *when) {
                (void)when;
                // Exceptions on the tap thread cannot be caught by the worker.
                @try {
                    atomic_store_explicit(&state->power, meanSquare(buffer), memory_order_relaxed);
                    [request appendAudioPCMBuffer:buffer];
                } @catch (NSException *exception) {
                    (void)exception;
                    state.status = ArkMicrophone;
                }
            }];
        installed = YES;
        [engine prepare];
        int signal = beforeCapture(control);
        if (signal) return signal;
        if (state.status != ArkPending) return state.status;
        if (![engine startAndReturnError:NULL]) return ArkMicrophone;
        double started = now();
        NSString *previous = nil;
        while (state.status == ArkPending) {
            uint8_t command = control.poll(control.context);
            if (command == 2) return ArkCancelled;
            double elapsed = now() - started;
            if (command == 1 || elapsed >= 60) break;
            if (!state.heard && elapsed >= 10) return ArkNoSpeech;
            if (!engine.isRunning) return ArkMicrophone;
            @autoreleasepool {
                NSString *preview = state.preview;
                NSData *delta = nil;
                if (preview.length && ![preview isEqualToString:previous]) {
                    previous = preview;
                    delta = [preview dataUsingEncoding:NSUTF8StringEncoding];
                }
                // A missing buffer must not sustain a high level indefinitely.
                float power = atomic_exchange_explicit(&state->power, 0.0f, memory_order_relaxed);
                if (control.update(control.context, power, delta.bytes, delta.length)) break;
            }
            [NSThread sleepForTimeInterval:0.04];
        }
        return state.status;
    } @finally {
        @try {
            [engine stop];
        } @finally {
            if (installed) [input removeTapOnBus:0];
        }
    }
}

static int finalizeSpeech(SFSpeechAudioBufferRecognitionRequest *request,
                          SFSpeechRecognitionTask *task, ArkSpeechResponse *state,
                          ArkControl control) {
    if (control.poll(control.context) == 2) return ArkCancelled;
    control.finishing(control.context);
    [request endAudio];
    [task finish];
    double deadline = now() + 3;
    while (state.status == ArkPending) {
        if (control.poll(control.context) == 2) return ArkCancelled;
        if (now() >= deadline) return state.heard ? ArkTimeout : ArkNoSpeech;
        [NSThread sleepForTimeInterval:0.04];
    }
    return state.status;
}

static int transcribe(ArkControl control, uint8_t *output, size_t capacity) {
    int signal = beforeCapture(control);
    if (signal) return signal;
    double deadline = now() + 30;
    int access = authorizeSpeech(control, deadline);
    if (access) return access;

    NSLocale *locale = [NSLocale localeWithLocaleIdentifier:@"zh-CN"];
    SFSpeechRecognizer *recognizer = [[SFSpeechRecognizer alloc] initWithLocale:locale];
    // An unsupported locale can fall back to the keyboard's dictation language.
    if (![recognizer.locale.languageCode isEqualToString:@"zh"] ||
        ![recognizer.locale.countryCode isEqualToString:@"CN"]) return ArkRecognizerMissing;
    if (!recognizer.supportsOnDeviceRecognition || !recognizer.isAvailable) {
        return ArkOfflineUnavailable;
    }
    access = authorizeMicrophone(control, deadline);
    if (access) return access;

    SFSpeechAudioBufferRecognitionRequest *request = [[SFSpeechAudioBufferRecognitionRequest alloc] init];
    request.requiresOnDeviceRecognition = YES;
    request.shouldReportPartialResults = YES;
    request.taskHint = SFSpeechRecognitionTaskHintDictation;
    // Recheck after the permission dialog. Both conditions are necessary to
    // keep recognition local and must hold before sending the first buffer.
    if (!recognizer.isAvailable || !recognizer.supportsOnDeviceRecognition ||
        !request.requiresOnDeviceRecognition) {
        return ArkOfflineUnavailable;
    }
    ArkSpeechResponse *state = [[ArkSpeechResponse alloc] init];
    atomic_init(&state->power, 0.0f);
    SFSpeechRecognitionTask *task = listen(recognizer, request, state);
    if (!task) return ArkOfflineUnavailable;
    @try {
        int result = record(request, state, control);
        if (result == ArkPending) result = finalizeSpeech(request, task, state, control);
        if (control.poll(control.context) == 2) return ArkCancelled;
        if (result != ArkFinal) return result;
        NSData *bytes = [state.text dataUsingEncoding:NSUTF8StringEncoding];
        if (!bytes.length || bytes.length > capacity) return ArkFailed;
        [bytes getBytes:output length:bytes.length];
        return (int)bytes.length;
    } @finally {
        if (state.status != ArkFinal) [task cancel];
    }
}

// The context and output buffer are borrowed for this synchronous call only.
// Returns a positive UTF-8 byte count or one of the negative status codes above.
int ark_dictate_zh_cn(const void *context, uint8_t (*poll)(const void *),
                      uint8_t (*update)(const void *, float, const uint8_t *, size_t),
                      void (*finishing)(const void *),
                      uint8_t *output, size_t capacity) {
    @autoreleasepool {
        @try {
            if (@available(macOS 10.15, *)) {
                return transcribe((ArkControl){context, poll, update, finishing}, output, capacity);
            }
            return ArkOfflineUnavailable;
        } @catch (NSException *exception) {
            // AVAudioEngine may throw when the input route changes during setup.
            (void)exception;
            return ArkMicrophone;
        }
    }
}
