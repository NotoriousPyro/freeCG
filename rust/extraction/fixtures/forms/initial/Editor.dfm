object Editor: TEditor
  OnCreate = SetupEditor
  object Actions: TPanel
    inline SaveButton: TButton
      OnClick = SaveClicked
    end
  end
  Columns = <
    item
      OnClick = Hidden
    end>
end
