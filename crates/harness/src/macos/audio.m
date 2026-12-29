// Core Audio queue ownership stays entirely in this translation unit.
// Queue callbacks run independently of AppKit. They only exchange bounded
// PCM blocks and counters with the Rust audio worker, never UI or network IO.
#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <CoreAudio/CoreAudio.h>
#import <stdatomic.h>

static AudioObjectPropertyAddress property(AudioObjectPropertySelector name, AudioObjectPropertyScope scope) {
    return (AudioObjectPropertyAddress){name,scope,kAudioObjectPropertyElementMain};
}

static NSString *deviceString(AudioDeviceID device, AudioObjectPropertySelector name) {
    AudioObjectPropertyAddress address=property(name,kAudioObjectPropertyScopeGlobal);
    CFStringRef value=NULL;
    UInt32 length=sizeof(value);
    if (AudioObjectGetPropertyData(device,&address,0,NULL,&length,&value)!=noErr) return nil;
    return CFBridgingRelease(value);
}

char *ch_audio_devices(void) {
    @autoreleasepool {
        AudioObjectPropertyAddress address=property(kAudioHardwarePropertyDefaultInputDevice,kAudioObjectPropertyScopeGlobal);
        AudioDeviceID current=kAudioObjectUnknown;
        UInt32 bytes=sizeof(current);
        AudioObjectGetPropertyData(kAudioObjectSystemObject,&address,0,NULL,&bytes,&current);
        address=property(kAudioHardwarePropertyDevices,kAudioObjectPropertyScopeGlobal);
        if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject,&address,0,NULL,&bytes)!=noErr ||
            bytes>4096*sizeof(AudioDeviceID)) return NULL;
        NSMutableData *storage=[NSMutableData dataWithLength:bytes];
        AudioDeviceID *ids=storage.mutableBytes;
        if (bytes && AudioObjectGetPropertyData(kAudioObjectSystemObject,&address,0,NULL,&bytes,ids)!=noErr) return NULL;
        NSMutableArray *inputs=[NSMutableArray array];
        NSString *selected=nil;
        for (UInt32 i=0;i<bytes/sizeof(AudioDeviceID);i++) {
            AudioDeviceID device=ids[i];
            address=property(kAudioDevicePropertyStreams,kAudioDevicePropertyScopeInput);
            UInt32 n=0;
            if (AudioObjectGetPropertyDataSize(device,&address,0,NULL,&n)!=noErr || !n) continue;
            NSString *uid=deviceString(device,kAudioDevicePropertyDeviceUID);
            NSString *name=deviceString(device,kAudioObjectPropertyName);
            if (!uid.length) continue;
            [inputs addObject:@{@"id":uid,@"name":name.length ? name : uid}];
            if (device==current) selected=uid;
        }
        NSData *data=[NSJSONSerialization dataWithJSONObject:@{@"devices":inputs,@"default":selected ?: NSNull.null}
            options:0 error:NULL];
        if (!data) return NULL;
        char *out=malloc(data.length+1);
        if (out) {memcpy(out,data.bytes,data.length);out[data.length]=0;}
        return out;
    }
}

// Asking for permission belongs to an explicit start, never enumeration.
// An unresolved system sheet must not keep the recording worker alive when
// the user hides the editor. AVFoundation retains no Rust pointer.
int ch_audio_permission(bool request) {
    @autoreleasepool {
        AVAuthorizationStatus status=[AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
        if (status==AVAuthorizationStatusAuthorized) return 1;
        if (status!=AVAuthorizationStatusNotDetermined) return -1;
        if (request) [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL allowed){
            (void)allowed;
        }];
        return 0;
    }
}

static AudioStreamBasicDescription pcm(double rate) {
    return (AudioStreamBasicDescription){
        .mSampleRate=rate,.mFormatID=kAudioFormatLinearPCM,
        .mFormatFlags=kAudioFormatFlagIsSignedInteger|kAudioFormatFlagIsPacked,
        .mBytesPerPacket=2,.mFramesPerPacket=1,.mBytesPerFrame=2,
        .mChannelsPerFrame=1,.mBitsPerChannel=16,
    };
}

enum { Samples=320, Blocks=32, Depth=4 };
typedef struct {
    AudioQueueRef queue;
    dispatch_semaphore_t available;
    atomic_int error;
    atomic_uint read, written;
    int16_t pcm[Blocks][Samples];
    uint32_t length[Blocks];
} CHRecorder;

static void received(void *ptr, AudioQueueRef queue, AudioQueueBufferRef buffer,
                     const AudioTimeStamp *stamp, UInt32 packets, const AudioStreamPacketDescription *descs) {
    (void)stamp;(void)packets;(void)descs;
    CHRecorder *recorder=ptr;
    unsigned next=atomic_load_explicit(&recorder->written,memory_order_relaxed);
    unsigned head=atomic_load_explicit(&recorder->read,memory_order_acquire);
    UInt32 bytes=buffer->mAudioDataByteSize;
    if (next-head>=Blocks || bytes>2*Samples || (bytes&1)) {
        // Do not splice later speech onto an earlier partial utterance.
        atomic_store(&recorder->error,-1);
    } else if (bytes) {
        memcpy(recorder->pcm[next%Blocks],buffer->mAudioData,bytes);
        recorder->length[next%Blocks]=bytes/2;
        atomic_store_explicit(&recorder->written,next+1,memory_order_release);
    }
    OSStatus result=AudioQueueEnqueueBuffer(queue,buffer,0,NULL);
    if (result) atomic_store(&recorder->error,result);
    dispatch_semaphore_signal(recorder->available);
}

void ch_record_close(void *handle) {
    CHRecorder *r=handle;
    if (r->queue) {
        AudioQueueStop(r->queue,true);
        AudioQueueDispose(r->queue,true);
    }
    r->available=nil;
    memset_s(r->pcm,sizeof(r->pcm),0,sizeof(r->pcm));
    free(r);
}

void *ch_record_open(const char *device,int32_t *error) {
    @autoreleasepool {
        CHRecorder *r=calloc(1,sizeof(CHRecorder));
        if (!r) {*error=-1;return NULL;}
        r->available=dispatch_semaphore_create(0);
        atomic_init(&r->error,0);
        atomic_init(&r->read,0);
        atomic_init(&r->written,0);
        AudioStreamBasicDescription format=pcm(16000);
        OSStatus result=AudioQueueNewInput(&format,received,r,NULL,NULL,0,&r->queue);
        if (!result) {
            NSString *uid=[NSString stringWithUTF8String:device];
            CFStringRef selected=(__bridge CFStringRef)uid;
            result=AudioQueueSetProperty(r->queue,kAudioQueueProperty_CurrentDevice,&selected,sizeof(selected));
            // A disappearing selected device must never silently route the
            // user's recording to the newly selected default microphone.
            if (!result) {
                UInt32 length=sizeof(CFStringRef);
                CFStringRef actual=NULL;
                result=AudioQueueGetProperty(r->queue,kAudioQueueProperty_CurrentDevice,&actual,&length);
                if (!result && (!actual || !CFEqual(actual,selected))) result=-2;
                if (actual) CFRelease(actual);
            }
        }
        for (int i=0;!result && i<Depth;i++) {
            AudioQueueBufferRef buffer=NULL;
            result=AudioQueueAllocateBuffer(r->queue,2*Samples,&buffer);
            if (!result) result=AudioQueueEnqueueBuffer(r->queue,buffer,0,NULL);
        }
        if (!result) result=AudioQueueStart(r->queue,NULL);
        if (result) {ch_record_close(r);*error=result;return NULL;}
        return r;
    }
}

int ch_record_read(void *ptr,int16_t *out) {
    CHRecorder *r=ptr;
    if (dispatch_semaphore_wait(r->available,dispatch_time(DISPATCH_TIME_NOW,30*NSEC_PER_MSEC))) return 0;
    if (atomic_load(&r->error)) return -1;
    unsigned head=atomic_load_explicit(&r->read,memory_order_relaxed);
    if (head==atomic_load_explicit(&r->written,memory_order_acquire)) return 0;
    unsigned n=r->length[head%Blocks];
    memcpy(out,r->pcm[head%Blocks],2*n);
    memset_s(r->pcm[head%Blocks],2*Samples,0,2*n);
    atomic_store_explicit(&r->read,head+1,memory_order_release);
    return (int)n;
}

typedef struct {
    AudioQueueRef queue;
    AudioQueueBufferRef buffers[Depth];
    atomic_bool busy[Depth];
    atomic_uint_fast64_t consumed;
    uint32_t index;
    bool started;
} CHSpeaker;

static void played(void *ptr, AudioQueueRef queue, AudioQueueBufferRef buffer) {
    (void)queue;
    CHSpeaker *s=ptr;
    for (int i=0;i<Depth;i++) {
        if (s->buffers[i]==buffer) {
            atomic_fetch_add(&s->consumed,buffer->mAudioDataByteSize/2);
            atomic_store_explicit(&s->busy[i],false,memory_order_release);
            return;
        }
    }
}

void ch_play_close(void *ptr) {
    CHSpeaker *s=ptr;
    if (s->queue) {
        // Never drain queued speech after a user interruption.
        AudioQueueStop(s->queue,true);
        AudioQueueDispose(s->queue,true);
    }
    free(s);
}

void *ch_play_open(uint32_t rate,int32_t *error) {
    CHSpeaker *s=calloc(1,sizeof(CHSpeaker));
    if (!s) {*error=-1;return NULL;}
    AudioStreamBasicDescription format=pcm(rate);
    atomic_init(&s->consumed,0);
    OSStatus result=AudioQueueNewOutput(&format,played,s,NULL,NULL,0,&s->queue);
    for (int i=0;!result && i<Depth;i++) {
        atomic_init(&s->busy[i],false);
        result=AudioQueueAllocateBuffer(s->queue,MAX(2,rate/50*2),&s->buffers[i]);
    }
    if (result) {ch_play_close(s);*error=result;return NULL;}
    return s;
}

int ch_play_write(void *ptr,const uint8_t *pcm,size_t length) {
    CHSpeaker *s=ptr;
    unsigned i=s->index;
    if (atomic_load_explicit(&s->busy[i],memory_order_acquire)) return 0;
    AudioQueueBufferRef buffer=s->buffers[i];
    UInt32 take=(UInt32)MIN((size_t)buffer->mAudioDataBytesCapacity,length);
    if (!take || (take&1)) return -1;
    memcpy(buffer->mAudioData,pcm,take);
    buffer->mAudioDataByteSize=take;
    atomic_store(&s->busy[i],true);
    if (AudioQueueEnqueueBuffer(s->queue,buffer,0,NULL)) return -1;
    if (!s->started) {
        if (AudioQueueStart(s->queue,NULL)) return -1;
        s->started=true;
    }
    s->index=(i+1)%Depth;
    return (int)take;
}

uint64_t ch_play_position(void *ptr) {
    CHSpeaker *s=ptr;
    AudioTimeStamp stamp={0};
    if (s->started && !AudioQueueGetCurrentTime(s->queue,NULL,&stamp,NULL) &&
        (stamp.mFlags&kAudioTimeStampSampleTimeValid) && stamp.mSampleTime>=0) {
        uint64_t samples=(uint64_t)stamp.mSampleTime;
        // Device time may include silence during a network stall. Never
        // claim that samples still queued for playback were already heard.
        return MIN(samples,atomic_load(&s->consumed));
    }
    return atomic_load(&s->consumed);
}
