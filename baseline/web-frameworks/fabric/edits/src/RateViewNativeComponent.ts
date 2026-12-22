import { codegenNativeComponent } from 'react-native';
import type { ViewProps } from 'react-native';
export interface NativeProps extends ViewProps {
  tint?: string;
}
export default codegenNativeComponent<NativeProps>('StarView');
