#import "Player.h"

@implementation Player
- (void)playSong:(NSString *)song withVolume:(int)volume { }
- (void)fadeForDuration:(int)seconds { }
- (void)run:(Mixer *)mixer { [mixer mixWithTrack:@"a"]; [mixer hiddenWithTrack:@"b"]; }
@end
