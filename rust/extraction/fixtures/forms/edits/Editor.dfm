object Editor: TEditor
  OnCreate = SetupEditor
  object Actions: TPanel
    inline CloseButton: TButton
      OnClick = CloseClicked
    end
  end
  Columns = <
    item
      OnClick = Hidden
    end>
end
