#import <UIKit/UIKit.h>

/// The handler receives an immutable, session-scoped command and never a URL.
typedef BOOL (^RSRemoteSend)(NSArray *request);

@interface RSRemoteControls : NSObject
- (instancetype)initWithSender:(RSRemoteSend)sender;
- (void)requestNotificationAccess;
- (void)showLink:(NSDictionary *)link artwork:(UIImage *)image;
- (void)invalidate;
@end
