@interface Player : NSObject
- (void)playSong:(NSString *)song withVolume:(int)volume;
- (void)fadeForDuration:(int)seconds;
@end
