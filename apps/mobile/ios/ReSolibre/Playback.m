#import <stdbool.h>
#import <stdint.h>
#import <React/RCTBridgeModule.h>
#import <React/RCTInvalidating.h>
#import <Security/Security.h>
#import "RemoteControls.h"

extern bool resolibre_start(intptr_t (*read)(uint8_t *, size_t), bool (*write)(const uint8_t *, size_t));
extern char *resolibre_exchange(const char *operation, const char *value);
extern void resolibre_free(char *response);

/// Keep device pins separate from account or music data. No iCloud synchronization.
static NSDictionary *vaultQuery(void) {
    return @{(__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService: @"com.resolibre.devices",
        (__bridge id)kSecAttrAccount: @"installation-v1",
        (__bridge id)kSecAttrSynchronizable: @NO};
}

/// Run on the Rust vault worker. A missing record differs from a locked Keychain.
static intptr_t readDevices(uint8_t *output, size_t capacity) {
    @autoreleasepool {
        NSMutableDictionary *query = [vaultQuery() mutableCopy];
        query[(__bridge id)kSecReturnData] = @YES;
        CFTypeRef result = NULL;
        OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result);
        NSData *bytes = CFBridgingRelease(result);
        if (status == errSecItemNotFound) return 0;
        if (status != errSecSuccess || !bytes.length || bytes.length > capacity) return -1;
        [bytes getBytes:output length:bytes.length];
        return (intptr_t)bytes.length;
    }
}

/// Persist only the bounded native record, available after first unlock on this device.
static bool writeDevices(const uint8_t *data, size_t count) {
    @autoreleasepool {
        if (!data || !count || count > 512) return false;
        NSDictionary *query = vaultQuery();
        NSDictionary *fields = @{(__bridge id)kSecValueData:[NSData dataWithBytes:data length:count],
            (__bridge id)kSecAttrAccessible:(__bridge id)kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly};
        OSStatus status = SecItemUpdate((__bridge CFDictionaryRef)query, (__bridge CFDictionaryRef)fields);
        if (status == errSecItemNotFound) {
            NSMutableDictionary *record = [query mutableCopy];
            [record addEntriesFromDictionary:fields];
            status = SecItemAdd((__bridge CFDictionaryRef)record, NULL);
        }
        return status == errSecSuccess;
    }
}

/// Copy a bounded response before releasing its Rust allocation.
static NSMutableDictionary *exchange(NSString *operation, NSString *value) {
    char *result = resolibre_exchange(operation.UTF8String, value.UTF8String);
    if (!result) return nil;
    NSData *data = [NSData dataWithBytes:result length:strlen(result)];
    resolibre_free(result);
    id decoded = [NSJSONSerialization JSONObjectWithData:data options:NSJSONReadingMutableContainers error:nil];
    return [decoded isKindOfClass:NSMutableDictionary.class] ? decoded : nil;
}

/// The link accepts only fixed RGB pixels. Never load a third-party image or URL.
static UIImage *decodeCover(NSString *encoded) {
    if (encoded.length != 512 * 512 * 4) return nil;
    NSData *rgb = [[NSData alloc] initWithBase64EncodedString:encoded options:0];
    if (rgb.length != 512 * 512 * 3) return nil;
    CGDataProviderRef provider = CGDataProviderCreateWithCFData((__bridge CFDataRef)rgb);
    CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
    CGImageRef image = CGImageCreate(512,512,8,24,512*3,space,kCGImageAlphaNone,provider,NULL,true,kCGRenderingIntentDefault);
    CGColorSpaceRelease(space);
    CGDataProviderRelease(provider);
    if (!image) return nil;
    UIImage *cover = [UIImage imageWithCGImage:image];
    CGImageRelease(image);
    return cover;
}

@interface Playback : NSObject <RCTBridgeModule, RCTInvalidating>
@property(nonatomic, strong) NSTimer *timer;
@property(nonatomic, strong) RSRemoteControls *controls;
@property(nonatomic, copy) NSDictionary *link;
@property(nonatomic, strong) UIImage *image;
@property(nonatomic, copy) NSString *imageURI;
@property(nonatomic) NSUInteger coverId;
@property(nonatomic, copy) NSString *pending;
@property(nonatomic) BOOL decoding;
- (BOOL)update:(NSString *)operation value:(NSString *)value;
@end

@implementation Playback
RCT_EXPORT_MODULE(Playback)

/// The timer and media center belong to the main queue.
+ (BOOL)requiresMainQueueSetup { return YES; }

/// Serialize UI requests with system transport events.
- (dispatch_queue_t)methodQueue { return dispatch_get_main_queue(); }

/// The phone is a controller on iOS. It does not publish an invented local track.
- (instancetype)init {
    if ((self = [super init])) {
        if (!resolibre_start(readDevices,writeDevices)) return nil;
        __weak Playback *weakSelf = self;
        _controls = [[RSRemoteControls alloc] initWithSender:^BOOL(NSArray *request) {
            NSData *data = [NSJSONSerialization dataWithJSONObject:request options:0 error:nil];
            NSString *value = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
            return [weakSelf update:@"send" value:value];
        }];
        [self update:@"view" value:@""];
        _timer = [NSTimer scheduledTimerWithTimeInterval:0.15 repeats:YES block:^(NSTimer *timer) {
            [weakSelf update:@"tick" value:@""];
        }];
    }
    return self;
}

/// Allow one conversion at a time and discard art from an earlier track or session.
- (void)decodePending {
    if (self.decoding || !self.pending.length) return;
    self.decoding = YES;
    NSString *source = self.pending;
    NSUInteger version = self.coverId;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        UIImage *image = decodeCover(source);
        NSString *base64 = image ? [UIImagePNGRepresentation(image) base64EncodedStringWithOptions:0] : nil;
        dispatch_async(dispatch_get_main_queue(), ^{
            self.decoding = NO;
            if (version != self.coverId) {
                [self decodePending];
                return;
            }
            self.pending = nil;
            self.image = image;
            self.imageURI = base64 ? [@"data:image/png;base64," stringByAppendingString:base64] : nil;
        });
    });
}

/// Publish only peer-approved facts. Never put the raw cover in a React polling response.
- (BOOL)update:(NSString *)operation value:(NSString *)value {
    NSMutableDictionary *link = exchange(operation,value);
    if (!link) return NO;
    if (link[@"art"]) {
        self.coverId++;
        self.pending = link[@"art"];
        [link removeObjectForKey:@"art"];
        self.image = nil;
        self.imageURI = nil;
        [self decodePending];
    }
    NSMutableDictionary *peer = link[@"peer"];
    if (self.imageURI && [peer isKindOfClass:NSMutableDictionary.class]) peer[@"coverId"] = @(self.coverId);
    self.link = link;
    [self.controls showLink:link artwork:self.image];
    return link[@"error"] == NSNull.null;
}

/// Expose only the shared typed remote actions, public labels and the selected cover.
RCT_EXPORT_METHOD(request:(NSString *)operation data:(NSString *)data
                  resolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject) {
    NSDictionary *input = [NSJSONSerialization JSONObjectWithData:[data dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil];
    if (![input isKindOfClass:NSDictionary.class]) { reject(@"input",@"Invalid command",nil); return; }
    NSString *value = input[@"value"] ?: @"";
    if (![value isKindOfClass:NSString.class] || value.length > 4096) { reject(@"input",@"Invalid command",nil); return; }
    NSDictionary *result = nil;
    if ([operation isEqual:@"remotePage"]) {
        result = exchange(@"rows",value);
    } else if ([operation isEqual:@"peerImage"]) {
        BOOL matches = [input[@"session"] isEqual:self.link[@"session"]] &&
            [input[@"coverId"] isEqual:@(self.coverId)] && [self.link[@"external"] boolValue];
        result = matches && self.imageURI ? @{@"cover": self.imageURI} : @{};
    } else {
        NSArray *operations = @[@"view",@"send",@"selectDevice",@"discover",@"disable",@"addDevice",
            @"join",@"confirm",@"stop",@"forget",@"forgetAll"];
        if (![operations containsObject:operation]) { reject(@"operation",@"Unknown operation",nil); return; }
        if (![operation isEqual:@"view"]) {
            if (![self update:operation value:value]) { reject(@"command",@"Device unavailable",nil); return; }
            if ([operation isEqual:@"selectDevice"] && [self.link[@"external"] boolValue]) {
                [self.controls requestNotificationAccess];
            }
        }
        if (self.link) result = @{@"link": self.link, @"version": @0, @"total": @0};
    }
    if (!result) { reject(@"service",@"Controller unavailable",nil); return; }
    NSData *bytes = [NSJSONSerialization dataWithJSONObject:result options:0 error:nil];
    resolve([[NSString alloc] initWithData:bytes encoding:NSUTF8StringEncoding]);
}

/// Cancel polling and pending cover updates before releasing the link.
- (void)invalidate {
    [self.timer invalidate];
    self.coverId++;
    self.pending = nil;
    [self.controls invalidate];
    exchange(@"close",@"");
}
@end
