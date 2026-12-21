export class DeliveryFactory {
  static open(): FirstParcel {
    return new FirstParcel();
  }
}

export class FirstParcel {
  deliver(): string {
    return "FirstParcel";
  }
}
