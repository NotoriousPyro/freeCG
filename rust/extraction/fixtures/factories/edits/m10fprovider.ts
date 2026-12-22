export class DeliveryFactory {
  static open(): SecondParcel {
    return new SecondParcel();
  }
}

export class SecondParcel {
  deliver(): string {
    return "SecondParcel";
  }
}
