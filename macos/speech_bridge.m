#import <AVFoundation/AVFoundation.h>
#import <Foundation/Foundation.h>
#import <Speech/Speech.h>
#import <math.h>
#import <stdbool.h>
#import <stdint.h>

typedef enum {
    T3_SPEECH_STARTED = 0,
    T3_SPEECH_PARTIAL = 1,
    T3_SPEECH_FINAL = 2,
    T3_SPEECH_LEVEL = 3,
    T3_SPEECH_ERROR = 4,
    T3_SPEECH_STOPPED = 5,
} T3SpeechEventKind;

typedef void (*T3SpeechCallback)(int32_t kind, const char *text, float level, uint64_t sessionId);

@interface T3SpeechSession : NSObject
@property (nonatomic, strong) AVAudioEngine *audioEngine;
@property (nonatomic, strong) SFSpeechRecognizer *recognizer;
@property (nonatomic, strong) SFSpeechAudioBufferRecognitionRequest *request;
@property (nonatomic, strong) SFSpeechRecognitionTask *task;
@property (nonatomic, assign) T3SpeechCallback callback;
@property (nonatomic, assign) uint64_t sessionId;
// Written on the main queue. The microphone's thread reads it, so it is atomic.
@property (atomic, assign) BOOL active;
@property (nonatomic, assign) BOOL requireOnDevice;
@property (nonatomic, assign) NSTimeInterval lastLevelAt;
@property (nonatomic, copy) NSString *lastTranscript;
@end

// Main queue only. A new object per session keeps pending permission and recognition
// callbacks bound to their original request, even across a quick stop and restart.
static T3SpeechSession *currentSession;

@implementation T3SpeechSession

- (void)emitKind:(T3SpeechEventKind)kind text:(NSString *)text level:(float)level {
    T3SpeechCallback cb = self.callback;
    uint64_t sessionId = self.sessionId;
    if (!cb) {
        return;
    }
    const char *utf8 = text ? [text UTF8String] : "";
    cb((int32_t)kind, utf8 ? utf8 : "", level, sessionId);
}

- (void)teardownEngine {
    if (self.audioEngine) {
        if (self.audioEngine.isRunning) {
            [self.audioEngine stop];
        }
        [self.audioEngine.inputNode removeTapOnBus:0];
        self.audioEngine = nil;
    }
    if (self.request) {
        [self.request endAudio];
        self.request = nil;
    }
}

- (void)stopSession:(BOOL)emitFinal {
    if (!self.active && !self.audioEngine && !self.task) {
        // Permission may still be pending. There will be no recognition result.
        if (emitFinal) {
            [self emitKind:T3_SPEECH_STOPPED text:nil level:0.0f];
        }
        return;
    }
    self.active = NO;
    [self teardownEngine];
    if (self.task) {
        [self.task cancel];
        self.task = nil;
    }
    self.recognizer = nil;
    if (emitFinal && self.lastTranscript.length > 0) {
        [self emitKind:T3_SPEECH_FINAL text:self.lastTranscript level:0.0f];
    }
    self.lastTranscript = nil;
    [self emitKind:T3_SPEECH_STOPPED text:nil level:0.0f];
}

- (void)beginRecording {
    [self teardownEngine];
    if (self.task) {
        [self.task cancel];
        self.task = nil;
    }

    SFSpeechRecognizer *rec = [[SFSpeechRecognizer alloc] initWithLocale:[NSLocale currentLocale]];
    if (!rec || !rec.isAvailable) {
        rec = [[SFSpeechRecognizer alloc] initWithLocale:[NSLocale localeWithLocaleIdentifier:@"en-US"]];
    }
    if (!rec || !rec.isAvailable) {
        [self emitKind:T3_SPEECH_ERROR text:@"macOS Speech Recognition is unavailable." level:0.0f];
        [self emitKind:T3_SPEECH_STOPPED text:nil level:0.0f];
        return;
    }

    AVAudioEngine *engine = [[AVAudioEngine alloc] init];
    AVAudioInputNode *inputNode = engine.inputNode;
    AVAudioFormat *format = [inputNode outputFormatForBus:0];
    if (!format || format.sampleRate <= 0 || format.channelCount == 0) {
        [self emitKind:T3_SPEECH_ERROR text:@"No active microphone input device found." level:0.0f];
        [self emitKind:T3_SPEECH_STOPPED text:nil level:0.0f];
        return;
    }

    SFSpeechAudioBufferRecognitionRequest *req = [[SFSpeechAudioBufferRecognitionRequest alloc] init];
    req.shouldReportPartialResults = YES;
    if (self.requireOnDevice) {
        if (!rec.supportsOnDeviceRecognition) {
            [self emitKind:T3_SPEECH_ERROR
                            text:@"On-device speech recognition is unavailable for this language. You can allow Apple server dictation in Settings → General."
                           level:0.0f];
            [self emitKind:T3_SPEECH_STOPPED text:nil level:0.0f];
            return;
        }
        req.requiresOnDeviceRecognition = YES;
    }
    if (@available(macOS 13.0, *)) {
        req.addsPunctuation = YES;
    }

    self.recognizer = rec;
    self.audioEngine = engine;
    self.request = req;
    self.active = YES;
    self.lastTranscript = @"";
    self.lastLevelAt = 0;

    __weak typeof(self) weakSelf = self;
    [inputNode installTapOnBus:0
                    bufferSize:1024
                        format:format
                         block:^(AVAudioPCMBuffer *buffer, AVAudioTime *when) {
        @autoreleasepool {
            (void)when;
            T3SpeechSession *strongSelf = weakSelf;
            if (!strongSelf || !strongSelf.active) {
                return;
            }
            // Its own reference: the main queue may let go of `request` meanwhile.
            [req appendAudioPCMBuffer:buffer];

            NSTimeInterval now = [NSDate timeIntervalSinceReferenceDate];
            if (now - strongSelf.lastLevelAt >= 0.08 && buffer.floatChannelData && buffer.frameLength > 0) {
                strongSelf.lastLevelAt = now;
                const float *samples = buffer.floatChannelData[0];
                AVAudioFrameCount n = buffer.frameLength;
                double sumSq = 0.0;
                for (AVAudioFrameCount i = 0; i < n; i++) {
                    double s = (double)samples[i];
                    sumSq += s * s;
                }
                float rms = (float)sqrt(sumSq / (double)n);
                float level = fminf(1.0f, rms * 6.0f);
                [strongSelf emitKind:T3_SPEECH_LEVEL text:nil level:level];
            }
        }
    }];

    [engine prepare];
    NSError *startErr = nil;
    if (![engine startAndReturnError:&startErr]) {
        NSString *msg = startErr.localizedDescription ?: @"Could not start microphone capture.";
        self.active = NO;
        [self teardownEngine];
        self.recognizer = nil;
        [self emitKind:T3_SPEECH_ERROR text:msg level:0.0f];
        [self emitKind:T3_SPEECH_STOPPED text:nil level:0.0f];
        return;
    }

    [self emitKind:T3_SPEECH_STARTED text:nil level:0.0f];

    // The recognizer may call back on the main queue or an internal queue. Process inline when
    // already on the main thread so a queued manual stop cannot race ahead of a final result.
    self.task = [rec recognitionTaskWithRequest:req resultHandler:^(SFSpeechRecognitionResult *result, NSError *error) {
        @autoreleasepool {
            NSString *formatted = result ? (result.bestTranscription.formattedString ?: @"") : nil;
            BOOL isFinal = result.isFinal;
            NSString *failure = error ? (error.localizedDescription ?: @"Speech recognition error.") : nil;
            if ([NSThread isMainThread]) {
                [weakSelf recognized:formatted isFinal:isFinal failure:failure];
            } else {
                dispatch_async(dispatch_get_main_queue(), ^{
                    [weakSelf recognized:formatted isFinal:isFinal failure:failure];
                });
            }
        }
    }];
}

// Main queue only. `formatted` is nil when there was no result, `failure` when there was no error.
- (void)recognized:(NSString *)formatted isFinal:(BOOL)isFinal failure:(NSString *)failure {
    // Also ignores the cancellation error raised when the user stops dictation.
    if (!self.active) {
        return;
    }
    if (formatted) {
        self.lastTranscript = formatted;
        [self emitKind:(isFinal ? T3_SPEECH_FINAL : T3_SPEECH_PARTIAL) text:formatted level:0.0f];
    }
    // A final result ends the session, whatever error comes along with it.
    BOOL finished = formatted && isFinal;
    if (!finished && !failure) {
        return;
    }
    if (!finished) {
        [self emitKind:T3_SPEECH_ERROR text:failure level:0.0f];
    }
    [self stopSession:NO];
    if (currentSession == self) {
        currentSession = nil;
    }
}

- (void)startWithCallback:(T3SpeechCallback)cb sessionId:(uint64_t)sessionId requireOnDevice:(BOOL)requireOnDevice {
    self.callback = cb;
    self.sessionId = sessionId;
    self.requireOnDevice = requireOnDevice;

    __weak typeof(self) weakSelf = self;
    [SFSpeechRecognizer requestAuthorization:^(SFSpeechRecognizerAuthorizationStatus status) {
        dispatch_async(dispatch_get_main_queue(), ^{
            T3SpeechSession *strongSelf = weakSelf;
            if (!strongSelf) {
                return;
            }
            if (status != SFSpeechRecognizerAuthorizationStatusAuthorized) {
                [strongSelf emitKind:T3_SPEECH_ERROR
                                text:@"Enable Speech Recognition permission in System Settings → Privacy & Security."
                               level:0.0f];
                [strongSelf emitKind:T3_SPEECH_STOPPED text:nil level:0.0f];
                return;
            }
            [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {
                dispatch_async(dispatch_get_main_queue(), ^{
                    T3SpeechSession *innerSelf = weakSelf;
                    if (!innerSelf) {
                        return;
                    }
                    if (!granted) {
                        [innerSelf emitKind:T3_SPEECH_ERROR
                                       text:@"Enable Microphone permission in System Settings → Privacy & Security."
                                      level:0.0f];
                        [innerSelf emitKind:T3_SPEECH_STOPPED text:nil level:0.0f];
                        return;
                    }
                    [innerSelf beginRecording];
                });
            }];
        });
    }];
}

@end

bool t3_speech_is_available(void) {
    @autoreleasepool {
        SFSpeechRecognizer *rec = [[SFSpeechRecognizer alloc] initWithLocale:[NSLocale currentLocale]];
        if (!rec) {
            rec = [[SFSpeechRecognizer alloc] initWithLocale:[NSLocale localeWithLocaleIdentifier:@"en-US"]];
        }
        return rec != nil;
    }
}

void t3_speech_start(T3SpeechCallback cb, uint64_t sessionId, bool requireOnDevice) {
    dispatch_async(dispatch_get_main_queue(), ^{
        [currentSession stopSession:NO];
        currentSession = [[T3SpeechSession alloc] init];
        [currentSession startWithCallback:cb sessionId:sessionId requireOnDevice:requireOnDevice ? YES : NO];
    });
}

void t3_speech_stop(uint64_t sessionId) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (currentSession.sessionId == sessionId) {
            [currentSession stopSession:YES];
            currentSession = nil;
        }
    });
}
