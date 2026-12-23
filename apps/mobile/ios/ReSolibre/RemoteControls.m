#import "RemoteControls.h"
#import <math.h>
#import <MediaPlayer/MediaPlayer.h>
#import <UserNotifications/UserNotifications.h>

static NSString *const Card = @"ReSolibre.Remote";

@interface RSRemoteControls () <UNUserNotificationCenterDelegate>
@property(nonatomic, copy) RSRemoteSend sender;
@property(nonatomic, strong) NSMutableDictionary<NSValue *, id> *handlers;
@property(nonatomic, copy) NSString *occurrence;
@property(nonatomic, copy) NSString *ticket;
@property(nonatomic, copy) NSDictionary *last;
@property(nonatomic, strong) UIImage *image;
- (BOOL)send:(NSString *)action position:(NSNumber *)seconds;
@end

@implementation RSRemoteControls

/// Register the fallback only for this controller, without starting an audio session.
- (instancetype)initWithSender:(RSRemoteSend)sender {
    if ((self = [super init])) {
        _sender = [sender copy];
        _handlers = [NSMutableDictionary dictionary];
        UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
        center.delegate = self;
        NSArray *actions = @[
            [UNNotificationAction actionWithIdentifier:@"previous" title:@"Previous" options:0],
            [UNNotificationAction actionWithIdentifier:@"toggle" title:@"Play / Pause" options:0],
            [UNNotificationAction actionWithIdentifier:@"next" title:@"Next" options:0]
        ];
        UNNotificationCategory *category = [UNNotificationCategory categoryWithIdentifier:Card
            actions:actions intentIdentifiers:@[] options:UNNotificationCategoryOptionNone];
        [center setNotificationCategories:[NSSet setWithObject:category]];
        [self dismissCard];
        NSNotificationCenter *events = NSNotificationCenter.defaultCenter;
        [events addObserver:self selector:@selector(background:) name:UIApplicationDidEnterBackgroundNotification object:nil];
        [events addObserver:self selector:@selector(foreground:) name:UIApplicationWillEnterForegroundNotification object:nil];
    }
    return self;
}

/// Ask only on an explicit PC selection. The app itself works when permission is denied.
- (void)requestNotificationAccess {
    [UNUserNotificationCenter.currentNotificationCenter requestAuthorizationWithOptions:UNAuthorizationOptionAlert
        completionHandler:^(BOOL granted, NSError *error) {
            if (error) NSLog(@"ReSolibre: notification request unavailable");
        }];
}

/// Offer actions when the phone is only a controller and iOS assigns Now Playing elsewhere.
- (void)background:(NSNotification *)event {
    if (!self.occurrence) return;
    self.ticket = NSUUID.UUID.UUIDString;
    UNMutableNotificationContent *content = [UNMutableNotificationContent new];
    content.title = @"ReSolibre";
    content.body = @"Control playback on the paired computer.";
    content.categoryIdentifier = Card;
    content.userInfo = @{@"ticket": self.ticket};
    content.interruptionLevel = UNNotificationInterruptionLevelPassive;
    UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:Card content:content trigger:nil];
    [UNUserNotificationCenter.currentNotificationCenter addNotificationRequest:request
        withCompletionHandler:^(NSError *error) {
            if (error && error.code != UNErrorCodeNotificationsNotAllowed) NSLog(@"ReSolibre: controls unavailable");
        }];
}

/// Returning to the player retires any previous background action.
- (void)foreground:(NSNotification *)event {
    [self dismissCard];
}

/// Revoke the ephemeral ticket before removing the system UI.
- (void)dismissCard {
    self.ticket = nil;
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    [center removePendingNotificationRequestsWithIdentifiers:@[Card]];
    [center removeDeliveredNotificationsWithIdentifiers:@[Card]];
}

/// Resolve a notification only against the live session for which it was issued.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
    withCompletionHandler:(void (^)(void))completion {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSString *action = response.actionIdentifier;
        NSDictionary *userInfo = response.notification.request.content.userInfo;
        BOOL matched = [self.ticket isEqual:userInfo[@"ticket"]] &&
            [response.notification.request.identifier isEqual:Card];
        if (matched && [@[@"previous", @"toggle", @"next"] containsObject:action]) {
            self.ticket = nil;
            [self send:action position:nil];
            // Leave time for the next encrypted round trip before iOS suspends the controller.
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 500 * NSEC_PER_MSEC), dispatch_get_main_queue(), completion);
        } else {
            completion();
        }
    });
}

/// Use the same typed requests as React. The transport rechecks the revision on delivery.
- (BOOL)send:(NSString *)action position:(NSNumber *)seconds {
    if (!self.occurrence || !self.sender) return NO;
    id intent = action;
    if ([action isEqual:@"play"] || [action isEqual:@"pause"] || [action isEqual:@"toggle"]) {
        BOOL play = [action isEqual:@"toggle"] ? ![self.last[@"playing"] boolValue] : [action isEqual:@"play"];
        intent = @{@"play": @(play)};
    } else if ([action isEqual:@"seek"]) {
        if (!seconds || !isfinite(seconds.doubleValue) || seconds.doubleValue < 0 ||
            seconds.doubleValue > [self.last[@"duration"] doubleValue]) return NO;
        intent = @{@"seek": @(seconds.integerValue)};
    }
    return self.sender(@[self.last[@"session"], self.last[@"revision"], intent]);
}

/// Capture an occurrence so a late Control Center event cannot reach the next track.
- (void)bind:(MPRemoteCommand *)command action:(NSString *)action {
    __weak RSRemoteControls *weakSelf = self;
    NSString *expected = self.occurrence;
    command.enabled = YES;
    id token = [command addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *event) {
        NSNumber *position = nil;
        if ([event isKindOfClass:MPChangePlaybackPositionCommandEvent.class]) {
            position = @(((MPChangePlaybackPositionCommandEvent *)event).positionTime);
        }
        __block BOOL accepted = NO;
        void (^deliver)(void) = ^{
            RSRemoteControls *owner = weakSelf;
            if ([expected isEqual:owner.occurrence]) accepted = [owner send:action position:position];
        };
        if (NSThread.isMainThread) deliver();
        else dispatch_sync(dispatch_get_main_queue(), deliver);
        return accepted ? MPRemoteCommandHandlerStatusSuccess : MPRemoteCommandHandlerStatusCommandFailed;
    }];
    self.handlers[[NSValue valueWithNonretainedObject:command]] = token;
}

/// Drop only this module's registrations and artwork. Do not retain desktop data offline.
- (void)clear {
    [self dismissCard];
    for (NSValue *key in self.handlers) {
        MPRemoteCommand *command = key.nonretainedObjectValue;
        [command removeTarget:self.handlers[key]];
        command.enabled = NO;
    }
    [self.handlers removeAllObjects];
    MPNowPlayingInfoCenter.defaultCenter.nowPlayingInfo = nil;
    self.last = nil;
    self.image = nil;
    self.occurrence = nil;
}

/// Publish only changes to the selected, authenticated track.
- (void)showLink:(NSDictionary *)link artwork:(UIImage *)image {
    NSDictionary *peer = link[@"peer"];
    if (![link[@"external"] boolValue] || ![peer isKindOfClass:NSDictionary.class] ||
        ![peer[@"index"] isKindOfClass:NSNumber.class]) {
        if (self.occurrence) [self clear];
        return;
    }
    NSString *identity = [NSString stringWithFormat:@"%@/%@/%@",link[@"session"],peer[@"revision"],peer[@"duration"]];
    if (![identity isEqual:self.occurrence]) {
        [self clear];
        self.occurrence = identity;
        MPRemoteCommandCenter *center = MPRemoteCommandCenter.sharedCommandCenter;
        [self bind:center.playCommand action:@"play"];
        [self bind:center.pauseCommand action:@"pause"];
        [self bind:center.togglePlayPauseCommand action:@"toggle"];
        [self bind:center.previousTrackCommand action:@"previous"];
        [self bind:center.nextTrackCommand action:@"next"];
        if ([peer[@"duration"] doubleValue] > 0) [self bind:center.changePlaybackPositionCommand action:@"seek"];
    }
    NSDictionary *facts = @{@"session":link[@"session"], @"revision":peer[@"revision"],
        @"title":peer[@"title"], @"artist":peer[@"artist"], @"duration":peer[@"duration"],
        @"playing":peer[@"playing"], @"position":peer[@"position"]};
    if ([facts isEqual:self.last] && image == self.image) return;
    self.last = facts;
    self.image = image;
    NSMutableDictionary *info = [@{
        MPMediaItemPropertyTitle: facts[@"title"],
        MPMediaItemPropertyArtist: facts[@"artist"],
        MPMediaItemPropertyAlbumTitle: link[@"device"],
        MPNowPlayingInfoPropertyElapsedPlaybackTime: facts[@"position"],
        MPNowPlayingInfoPropertyPlaybackRate: [facts[@"playing"] boolValue] ? @1 : @0,
    } mutableCopy];
    if ([facts[@"duration"] doubleValue] > 0) info[MPMediaItemPropertyPlaybackDuration] = facts[@"duration"];
    if (image) info[MPMediaItemPropertyArtwork] = [[MPMediaItemArtwork alloc]
        initWithBoundsSize:image.size requestHandler:^UIImage *(CGSize size) { return image; }];
    MPNowPlayingInfoCenter.defaultCenter.nowPlayingInfo = info;
}

/// Stop receiving events when React destroys this bridge.
- (void)invalidate {
    [NSNotificationCenter.defaultCenter removeObserver:self];
    if (self.occurrence) [self clear];
    self.sender = nil;
}
@end
