export class ClassA {
  static open(): ClassA {
    return new ClassA();
  }

  notify(): string {
    return "m10f-class-a";
  }
}
